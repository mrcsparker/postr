//! Native `PostgreSQL` `LANGUAGE ruby` handler and validator logic.

use std::collections::HashSet;
use std::ffi::CStr;

use pgrx::pg_catalog::pg_proc::{PgProc, ProArgMode, ProKind, ProParallel};
use pgrx::prelude::*;
use pgrx::spi::quote_qualified_identifier;
use pgrx::trigger_support::{PgTrigger, called_as_trigger};

use crate::error::PostrError;
use crate::pg_support::{
    format_type_name, function_arg_datum, is_array_type, is_polymorphic_type, is_pseudo_type,
    pg_allocated_cstr_to_string, pg_proc,
};
use crate::runtime::{NativeCallContext, with_ruby};
use crate::type_mapping::RubyTypeMapper;

/// Fully resolved `PostgreSQL` metadata for a native Ruby function.
#[derive(Debug)]
pub(crate) struct RubyLanguageFunction {
    function_oid: pg_sys::Oid,
    schema_name: String,
    function_name: String,
    argument_names: Vec<String>,
    argument_types: Vec<pg_sys::Oid>,
    returns_set: bool,
    return_type: pg_sys::Oid,
    source: String,
}

impl RubyLanguageFunction {
    fn qualified_name(&self) -> String {
        quote_qualified_identifier(&self.schema_name, &self.function_name)
    }

    fn source_name(&self) -> String {
        format!(
            "postr://function/{}#{}",
            self.qualified_name(),
            self.function_oid
        )
    }
}

/// Fully resolved metadata for a native Ruby trigger function.
#[derive(Debug)]
struct RubyTriggerFunction {
    function_oid: pg_sys::Oid,
    qualified_name: String,
    source: String,
}

impl RubyTriggerFunction {
    fn source_name(&self) -> String {
        format!(
            "postr://trigger/{}#{}",
            self.qualified_name, self.function_oid
        )
    }
}

/// Fully resolved metadata for an anonymous inline Ruby block.
#[derive(Debug)]
struct RubyInlineBlock {
    source: String,
    source_name: String,
}

#[derive(Debug)]
struct RubyFunctionArgument {
    mode: ProArgMode,
    type_oid: pg_sys::Oid,
    declared_name: Option<String>,
}

impl RubyFunctionArgument {
    fn accepts_input(&self) -> bool {
        matches!(
            self.mode,
            ProArgMode::In | ProArgMode::InOut | ProArgMode::Variadic
        )
    }

    fn produces_output(&self) -> bool {
        matches!(
            self.mode,
            ProArgMode::Out | ProArgMode::InOut | ProArgMode::Table
        )
    }
}

#[derive(Debug)]
struct RubyCallSignature {
    argument_names: Vec<String>,
    argument_types: Vec<pg_sys::Oid>,
}

#[derive(Clone, Copy, Debug)]
enum SignatureTypePosition {
    Argument,
    Return,
    SetReturn,
    OutputColumn,
    VariadicElement,
}

impl SignatureTypePosition {
    const fn label(self) -> &'static str {
        match self {
            Self::Argument => "argument position",
            Self::Return => "return position",
            Self::SetReturn => "SETOF return position",
            Self::OutputColumn => "output column position",
            Self::VariadicElement => "VARIADIC element position",
        }
    }
}

/// Native handler and validator entry points for `LANGUAGE ruby`.
pub(crate) struct RubyLanguageHandler;

impl RubyLanguageHandler {
    /// Execute a `PostgreSQL` `LANGUAGE ruby` function.
    pub(crate) fn call(fcinfo: pg_sys::FunctionCallInfo) -> Result<pg_sys::Datum, PostrError> {
        if is_trigger_call(fcinfo)? {
            return Self::call_trigger(fcinfo);
        }

        let function = Self::load_function(fcinfo)?;
        let source_name = function.source_name();

        with_ruby(|runtime| {
            let mapper = RubyTypeMapper::new(&runtime);
            let call_args = mapper.build_call_arguments(
                fcinfo,
                &function.argument_names,
                &function.argument_types,
            )?;
            let call_context = NativeCallContext::new(call_args.args, call_args.argv);

            if function.returns_set {
                let result = runtime.run_native_setof_cached(
                    function.function_oid,
                    function.source.as_str(),
                    source_name.as_str(),
                    call_context,
                )?;

                mapper.materialize_setof_result(fcinfo, function.return_type, result)
            } else {
                let result = runtime.run_native_cached(
                    function.function_oid,
                    function.source.as_str(),
                    source_name.as_str(),
                    call_context,
                )?;

                mapper.ruby_value_to_datum(fcinfo, function.return_type, result)
            }
        })
    }

    /// Execute an anonymous `DO LANGUAGE ruby` block.
    pub(crate) fn inline(fcinfo: pg_sys::FunctionCallInfo) -> Result<(), PostrError> {
        let block = Self::load_inline_block(fcinfo)?;
        with_ruby(|runtime| runtime.run_inline(block.source.as_str(), block.source_name.as_str()))
    }

    /// Validate a `PostgreSQL` function declared with `LANGUAGE ruby`.
    pub(crate) fn validate(fcinfo: pg_sys::FunctionCallInfo) -> Result<(), PostrError> {
        let validator_oid = function_oid_from_fcinfo(fcinfo, "validator")?;
        // SAFETY: `PostgreSQL` calls the validator with the target function OID as arg 0.
        let function_oid = unsafe {
            pgrx::pg_getarg::<pg_sys::Oid>(fcinfo, 0).ok_or_else(|| {
                PostrError::InvalidInput("ruby validator requires a target function OID".into())
            })?
        };

        // SAFETY: `PostgreSQL` uses this guard to restrict validator access.
        let allowed = unsafe { pg_sys::CheckFunctionValidatorAccess(validator_oid, function_oid) };
        if !allowed {
            return Ok(());
        }

        Self::validate_pg_proc(function_oid, &pg_proc(function_oid)?).map(|_| ())
    }

    fn load_function(fcinfo: pg_sys::FunctionCallInfo) -> Result<RubyLanguageFunction, PostrError> {
        let function_oid = function_oid_from_fcinfo(fcinfo, "call handler")?;
        let function = pg_proc(function_oid)?;
        let call_signature = Self::validate_function_signature(&function)?;

        Ok(RubyLanguageFunction {
            function_oid,
            schema_name: pg_allocated_cstr_to_string(
                // SAFETY: `PostgreSQL` allocates the returned string for a valid function OID.
                unsafe { pg_sys::get_namespace_name(pg_sys::get_func_namespace(function_oid)) },
                "function schema",
            )?,
            function_name: pg_allocated_cstr_to_string(
                // SAFETY: `PostgreSQL` allocates the returned string for a valid function OID.
                unsafe { pg_sys::get_func_name(function_oid) },
                "function name",
            )?,
            argument_names: call_signature.argument_names,
            argument_types: call_signature.argument_types,
            returns_set: function.proretset(),
            return_type: function.prorettype(),
            source: function.prosrc(),
        })
    }

    fn load_trigger_function(
        fcinfo: pg_sys::FunctionCallInfo,
    ) -> Result<RubyTriggerFunction, PostrError> {
        let function_oid = function_oid_from_fcinfo(fcinfo, "trigger handler")?;
        let function = pg_proc(function_oid)?;
        Self::validate_trigger_signature(&function)?;

        Ok(RubyTriggerFunction {
            function_oid,
            qualified_name: qualified_name(function_oid)?,
            source: function.prosrc(),
        })
    }

    fn load_inline_block(fcinfo: pg_sys::FunctionCallInfo) -> Result<RubyInlineBlock, PostrError> {
        let datum = function_arg_datum(fcinfo, 0).ok_or_else(|| {
            PostrError::InvalidInput("ruby inline handler requires an inline code block".into())
        })?;
        // SAFETY: the inline handler's first argument is a live `InlineCodeBlock *` supplied by
        // `PostgreSQL` for the current `DO LANGUAGE ruby` invocation.
        let codeblock = unsafe {
            datum
                .cast_mut_ptr::<pg_sys::InlineCodeBlock>()
                .as_ref()
                .ok_or_else(|| {
                    PostrError::RubyRuntime("ruby inline handler received a null code block".into())
                })?
        };

        if codeblock.source_text.is_null() {
            return Err(PostrError::InvalidInput(
                "ruby inline handler received empty source text".into(),
            ));
        }

        // SAFETY: `source_text` was checked for null and points at a NUL-terminated C string owned
        // by `PostgreSQL` for the lifetime of the inline handler call.
        let source = unsafe { CStr::from_ptr(codeblock.source_text) }
            .to_string_lossy()
            .into_owned();

        Ok(RubyInlineBlock {
            source,
            source_name: String::from("postr://inline/do-language-ruby"),
        })
    }

    fn validate_pg_proc(
        function_oid: pg_sys::Oid,
        function: &PgProc,
    ) -> Result<Vec<String>, PostrError> {
        let call_signature = if is_trigger_return_type(function.prorettype()) {
            Self::validate_trigger_signature(function)?
        } else {
            Self::validate_function_signature(function)?
        };
        let function_name =
            source_name(function_oid, is_trigger_return_type(function.prorettype()))?;
        validate_parallel_safety(function)?;
        with_ruby(|runtime| {
            runtime.validate_native_callable(function.prosrc().as_str(), function_name.as_str())
        })?;

        Ok(call_signature.argument_names)
    }

    fn validate_function_signature(function: &PgProc) -> Result<RubyCallSignature, PostrError> {
        if function.prokind() != ProKind::Function {
            return Err(PostrError::InvalidInput(
                "LANGUAGE ruby currently supports functions only".into(),
            ));
        }

        if is_trigger_return_type(function.prorettype()) {
            return Err(PostrError::InvalidInput(
                "LANGUAGE ruby trigger functions must be invoked by CREATE TRIGGER".into(),
            ));
        }

        let arguments = resolve_function_arguments(function)?;
        validate_variadic_arguments(arguments.as_slice(), function.provariadic())?;

        validate_return_type(function.prorettype(), function.proretset())?;

        for argument in &arguments {
            if !argument.accepts_input() {
                continue;
            }

            validate_argument_type(argument.type_oid)?;
        }

        for argument in &arguments {
            if !argument.produces_output() {
                continue;
            }

            validate_output_field_type(argument.type_oid)?;
        }

        build_call_signature(arguments.as_slice())
    }

    fn validate_trigger_signature(function: &PgProc) -> Result<RubyCallSignature, PostrError> {
        if function.prokind() != ProKind::Function {
            return Err(PostrError::InvalidInput(
                "LANGUAGE ruby currently supports functions only".into(),
            ));
        }

        if function.proretset() {
            return Err(PostrError::InvalidInput(
                "LANGUAGE ruby trigger functions cannot return SETOF".into(),
            ));
        }

        if function.pronargs() != 0 {
            return Err(PostrError::InvalidInput(
                "LANGUAGE ruby trigger functions cannot declare SQL arguments".into(),
            ));
        }

        if function
            .proargmodes()
            .into_iter()
            .any(|mode| mode != ProArgMode::In)
        {
            return Err(PostrError::InvalidInput(
                "LANGUAGE ruby trigger functions cannot declare OUT, INOUT, TABLE, or VARIADIC arguments"
                    .into(),
            ));
        }

        Ok(RubyCallSignature {
            argument_names: Vec::new(),
            argument_types: Vec::new(),
        })
    }

    fn call_trigger(fcinfo: pg_sys::FunctionCallInfo) -> Result<pg_sys::Datum, PostrError> {
        let function = Self::load_trigger_function(fcinfo)?;
        // SAFETY: PostgreSQL owns the active call frame and `is_trigger_call` verified that this
        // invocation carries trigger context.
        let call_info = unsafe {
            fcinfo.as_ref().ok_or_else(|| {
                PostrError::RubyRuntime("trigger handler received a null fcinfo".into())
            })?
        };
        // SAFETY: `call_info` is the live trigger call frame for this handler invocation.
        let trigger = unsafe { PgTrigger::from_fcinfo(call_info).map_err(pg_trigger_error)? };

        with_ruby(|runtime| {
            let mapper = RubyTypeMapper::new(&runtime);
            let trigger_arguments = mapper.build_trigger_arguments(&trigger)?;
            let result = runtime.run_native_cached(
                function.function_oid,
                function.source.as_str(),
                function.source_name().as_str(),
                NativeCallContext::with_trigger(
                    trigger_arguments.args,
                    trigger_arguments.argv,
                    trigger_arguments.trigger,
                ),
            )?;

            mapper.ruby_value_to_trigger_datum(&trigger, result)
        })
    }
}

fn validate_parallel_safety(function: &PgProc) -> Result<(), PostrError> {
    if function.proparallel() == ProParallel::Unsafe {
        return Ok(());
    }

    Err(PostrError::InvalidInput(
        "LANGUAGE ruby functions must be declared PARALLEL UNSAFE; embedded Ruby has not been hardened for PARALLEL SAFE or PARALLEL RESTRICTED execution".into(),
    ))
}

fn function_oid_from_fcinfo(
    fcinfo: pg_sys::FunctionCallInfo,
    label: &str,
) -> Result<pg_sys::Oid, PostrError> {
    // SAFETY: `PostgreSQL` owns the `fcinfo` pointer for the active call.
    let call_info = unsafe {
        fcinfo
            .as_ref()
            .ok_or_else(|| PostrError::RubyRuntime(format!("{label} received a null fcinfo")))?
    };
    // SAFETY: `PostgreSQL` owns `flinfo` for the active call frame.
    let function_info = unsafe {
        call_info
            .flinfo
            .as_ref()
            .ok_or_else(|| PostrError::RubyRuntime(format!("{label} received a null flinfo")))?
    };

    Ok(function_info.fn_oid)
}

fn qualified_name(function_oid: pg_sys::Oid) -> Result<String, PostrError> {
    let schema_name = pg_allocated_cstr_to_string(
        // SAFETY: `PostgreSQL` allocates the returned string for a valid function OID.
        unsafe { pg_sys::get_namespace_name(pg_sys::get_func_namespace(function_oid)) },
        "function schema",
    )?;
    let function_name = pg_allocated_cstr_to_string(
        // SAFETY: `PostgreSQL` allocates the returned string for a valid function OID.
        unsafe { pg_sys::get_func_name(function_oid) },
        "function name",
    )?;

    Ok(quote_qualified_identifier(&schema_name, &function_name))
}

fn source_name(function_oid: pg_sys::Oid, is_trigger: bool) -> Result<String, PostrError> {
    let kind = if is_trigger { "trigger" } else { "function" };
    Ok(format!(
        "postr://{kind}/{}#{function_oid}",
        qualified_name(function_oid)?
    ))
}

fn is_trigger_return_type(type_oid: pg_sys::Oid) -> bool {
    type_oid == pg_sys::TRIGGEROID
}

fn is_trigger_call(fcinfo: pg_sys::FunctionCallInfo) -> Result<bool, PostrError> {
    if fcinfo.is_null() {
        return Err(PostrError::RubyRuntime(
            "call handler received a null fcinfo".into(),
        ));
    }

    // SAFETY: `fcinfo` is a live PostgreSQL function-call frame.
    Ok(unsafe { called_as_trigger(fcinfo) })
}

fn pg_trigger_error(error: impl std::error::Error) -> PostrError {
    PostrError::RubyRuntime(error.to_string())
}

fn resolve_function_arguments(function: &PgProc) -> Result<Vec<RubyFunctionArgument>, PostrError> {
    let argument_types = function.proallargtypes();
    let argument_modes = function.proargmodes();
    let mut argument_names = function.proargnames();
    argument_names.resize(argument_types.len(), None);

    if argument_types.len() != argument_modes.len() {
        return Err(PostrError::RubyRuntime(format!(
            "pg_proc metadata for {} has mismatched argument type/mode counts",
            function.oid()
        )));
    }

    Ok(argument_types
        .into_iter()
        .zip(argument_modes)
        .zip(argument_names)
        .map(|((type_oid, mode), declared_name)| RubyFunctionArgument {
            mode,
            type_oid,
            declared_name: declared_name.filter(|name| !name.is_empty()),
        })
        .collect())
}

fn build_call_signature(
    arguments: &[RubyFunctionArgument],
) -> Result<RubyCallSignature, PostrError> {
    let mut used_names = HashSet::new();
    let mut argument_names = Vec::new();
    let mut argument_types = Vec::new();

    for argument in arguments.iter().filter(|argument| argument.accepts_input()) {
        argument_names.push(runtime_argument_name(
            &mut used_names,
            argument.declared_name.as_deref(),
            argument_names.len() + 1,
        )?);
        argument_types.push(argument.type_oid);
    }

    Ok(RubyCallSignature {
        argument_names,
        argument_types,
    })
}

fn runtime_argument_name(
    used_names: &mut HashSet<String>,
    declared_name: Option<&str>,
    position: usize,
) -> Result<String, PostrError> {
    if let Some(name) = declared_name {
        let name = name.to_owned();
        if !used_names.insert(name.clone()) {
            return Err(PostrError::InvalidInput(format!(
                "LANGUAGE ruby requires unique input argument names, but {name:?} is repeated"
            )));
        }

        Ok(name)
    } else {
        let synthetic = next_synthetic_argument_name(used_names, position);
        used_names.insert(synthetic.clone());
        Ok(synthetic)
    }
}

fn next_synthetic_argument_name(used_names: &HashSet<String>, start_at: usize) -> String {
    let mut ordinal = start_at;

    loop {
        let candidate = format!("__postr_arg{ordinal}");
        if !used_names.contains(&candidate) {
            return candidate;
        }
        ordinal += 1;
    }
}

fn validate_return_type(type_oid: pg_sys::Oid, returns_set: bool) -> Result<(), PostrError> {
    if returns_set {
        if type_oid == pg_sys::VOIDOID {
            return Err(PostrError::InvalidInput(
                "LANGUAGE ruby cannot return SETOF void".into(),
            ));
        }
        if type_oid == pg_sys::RECORDOID || !is_pseudo_type(type_oid) {
            return Ok(());
        }

        return unsupported_pseudotype_error(type_oid, SignatureTypePosition::SetReturn);
    }

    if matches!(type_oid, pg_sys::VOIDOID | pg_sys::RECORDOID) || !is_pseudo_type(type_oid) {
        Ok(())
    } else {
        unsupported_pseudotype_error(type_oid, SignatureTypePosition::Return)
    }
}

fn validate_argument_type(type_oid: pg_sys::Oid) -> Result<(), PostrError> {
    if type_oid == pg_sys::RECORDOID || !is_pseudo_type(type_oid) {
        Ok(())
    } else {
        unsupported_pseudotype_error(type_oid, SignatureTypePosition::Argument)
    }
}

fn validate_output_field_type(type_oid: pg_sys::Oid) -> Result<(), PostrError> {
    if !is_pseudo_type(type_oid) {
        return Ok(());
    }

    if type_oid == pg_sys::RECORDOID {
        return Err(PostrError::InvalidInput(
            "LANGUAGE ruby does not support record output columns yet; use a named composite type"
                .into(),
        ));
    }

    unsupported_pseudotype_error(type_oid, SignatureTypePosition::OutputColumn)
}

fn validate_variadic_arguments(
    arguments: &[RubyFunctionArgument],
    variadic_element_type: Option<pg_sys::Oid>,
) -> Result<(), PostrError> {
    let mut variadic_position = None;

    for (index, argument) in arguments.iter().enumerate() {
        if argument.mode != ProArgMode::Variadic {
            continue;
        }

        if variadic_position.is_some() {
            return Err(PostrError::InvalidInput(
                "LANGUAGE ruby supports at most one VARIADIC argument".into(),
            ));
        }

        variadic_position = Some(index);
    }

    let Some(variadic_position) = variadic_position else {
        return Ok(());
    };
    let variadic_argument = &arguments[variadic_position];

    if arguments
        .iter()
        .skip(variadic_position + 1)
        .any(RubyFunctionArgument::accepts_input)
    {
        return Err(PostrError::InvalidInput(
            "LANGUAGE ruby requires VARIADIC arguments to be the final input parameter".into(),
        ));
    }

    if !is_array_type(variadic_argument.type_oid) {
        return Err(PostrError::InvalidInput(format!(
            "LANGUAGE ruby VARIADIC argument {} must use a PostgreSQL array type",
            format_type_name(variadic_argument.type_oid)?
        )));
    }

    if let Some(variadic_element_type) = variadic_element_type {
        if variadic_element_type == pg_sys::RECORDOID {
            return Err(PostrError::InvalidInput(
                "LANGUAGE ruby does not support VARIADIC record arguments yet; declare a named composite type array"
                    .into(),
            ));
        }

        if is_pseudo_type(variadic_element_type) {
            return unsupported_pseudotype_error(
                variadic_element_type,
                SignatureTypePosition::VariadicElement,
            );
        }
    }

    Ok(())
}

fn unsupported_pseudotype_error(
    type_oid: pg_sys::Oid,
    position: SignatureTypePosition,
) -> Result<(), PostrError> {
    let type_name = format_type_name(type_oid)?;
    let detail = if is_polymorphic_type(type_oid) {
        format!(
            "LANGUAGE ruby does not support polymorphic pseudotype {type_name} in {}; use a concrete SQL type",
            position.label()
        )
    } else {
        format!(
            "LANGUAGE ruby does not support pseudotype {type_name} in {}",
            position.label()
        )
    };

    Err(PostrError::InvalidInput(detail))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn synthetic_argument_names_skip_existing_values() {
        let used = HashSet::from([
            "__postr_arg1".to_owned(),
            "__postr_arg2".to_owned(),
            "name".to_owned(),
        ]);

        assert_eq!(next_synthetic_argument_name(&used, 1), "__postr_arg3");
    }

    #[test]
    fn polymorphic_type_detection_matches_postgres_macros() {
        assert!(is_polymorphic_type(pg_sys::ANYELEMENTOID));
        assert!(is_polymorphic_type(pg_sys::ANYCOMPATIBLEARRAYOID));
        assert!(!is_polymorphic_type(pg_sys::TEXTOID));
    }
}
