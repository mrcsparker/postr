//! Ruby-visible `Postr` helpers that make `LANGUAGE ruby` feel like an environment.

use std::ffi::CString;
use std::os::raw::c_char;
use std::os::raw::c_long;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};

use magnus::{
    Error as MagnusError, Module, RArray, RClass, RHash, Ruby, Symbol, TryConvert,
    Value as RubyValue, function, scan_args::scan_args, value::ReprValue,
};
use pgrx::pg_sys::panic::CaughtError;
use pgrx::spi::{Spi, quote_identifier};
use pgrx::{notice, pg_sys, warning};

use crate::error::PostrError;
use crate::pg_support::{array_type_oid, base_type_oid, format_type_name, resolve_type_name_oid};
use crate::runtime::RubyRuntime;
use crate::type_mapping::RubyTypeMapper;

const BIG_DECIMAL_PATH: &str = "::BigDecimal";
const DATE_PATH: &str = "::Date";
const DATE_TIME_PATH: &str = "::DateTime";
const POSTR_DATABASE_ERROR_PATH: &str = "::Postr::DatabaseError";
const POSTR_INTERVAL_PATH: &str = "::Postr::Interval";
const POSTR_NETWORK_PATH: &str = "::Postr::Network";
const POSTR_PARAM_PATH: &str = "::Postr::Param";
const POSTR_RANGE_PATH: &str = "::Postr::Range";
const POSTR_UUID_PATH: &str = "::Postr::Uuid";

struct QueryParam {
    type_oid: pg_sys::Oid,
    value: RubyValue,
}

struct QueryRequest {
    sql: String,
    params: RArray,
}

struct RawSpiArgs {
    argtypes: Vec<pg_sys::Oid>,
    datums: Vec<pg_sys::Datum>,
    nulls: Vec<c_char>,
}

struct RawSpiResult {
    table: *mut pg_sys::SPITupleTable,
    row_count: usize,
}

impl QueryRequest {
    fn from_ruby_args(args: &[RubyValue]) -> Result<Self, MagnusError> {
        let args = scan_args::<(String,), (), RArray, (), (), ()>(args)?;
        let (sql,) = args.required;

        Ok(Self {
            sql,
            params: args.splat,
        })
    }

    fn sql(&self) -> &str {
        self.sql.as_str()
    }

    fn validate(&self, ruby: &Ruby) -> Result<(), MagnusError> {
        validate_text_input(ruby, self.sql(), "SQL")
    }

    fn build_spi_args(
        &self,
        ruby: &Ruby,
        mapper: &RubyTypeMapper<'_>,
    ) -> Result<RawSpiArgs, PostrError> {
        let mut argtypes = Vec::with_capacity(self.params.len());
        let mut datums = Vec::with_capacity(self.params.len());
        let mut nulls = Vec::with_capacity(self.params.len());
        for index in 0..self.params.len() {
            let ordinal = index + 1;
            let ruby_index = isize::try_from(index).map_err(|_| {
                PostrError::RubyRuntime(format!(
                    "could not address Ruby parameter {ordinal} in Postr query splat"
                ))
            })?;
            let value = self
                .params
                .entry::<RubyValue>(ruby_index)
                .map_err(ruby_execution_error)?;
            let value_context = format!("Postr SQL parameter ${ordinal}");
            let param = QueryParam::from_ruby(ruby, value, value_context.as_str())?;
            let type_oid = param.type_oid;
            let (datum, null) = param.into_raw_spi_arg(mapper, value_context.as_str())?;
            argtypes.push(type_oid);
            datums.push(datum);
            nulls.push(null);
        }

        Ok(RawSpiArgs {
            argtypes,
            datums,
            nulls,
        })
    }
}

impl QueryParam {
    fn from_ruby(ruby: &Ruby, value: RubyValue, value_context: &str) -> Result<Self, PostrError> {
        if value.is_kind_of(ruby_class(ruby, POSTR_PARAM_PATH)?) {
            let wrapped_value = value.funcall("value", ()).map_err(ruby_execution_error)?;
            let type_name: String = value.funcall("type", ()).map_err(ruby_execution_error)?;
            validate_query_type_name(type_name.as_str(), value_context)?;

            return Ok(Self {
                type_oid: resolve_type_name_oid(type_name.as_str(), value_context)?,
                value: wrapped_value,
            });
        }

        Ok(Self {
            type_oid: infer_query_param_type(ruby, value, value_context)?,
            value,
        })
    }

    fn into_raw_spi_arg(
        self,
        mapper: &RubyTypeMapper<'_>,
        value_context: &str,
    ) -> Result<(pg_sys::Datum, c_char), PostrError> {
        let datum =
            mapper.ruby_value_to_typed_option_datum(self.type_oid, self.value, value_context)?;

        Ok(datum.map_or_else(
            || (pg_sys::Datum::from(0_usize), spi_null_flag()),
            |datum| (datum, spi_present_flag()),
        ))
    }
}

impl RawSpiResult {
    fn len(&self) -> usize {
        self.row_count
    }

    fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn columns(&self) -> Result<usize, PostrError> {
        let tuple_desc = self.tuple_desc()?;
        // SAFETY: `tuple_desc` comes from the current `SPI_tuptable`.
        usize::try_from(unsafe { (*tuple_desc).natts }).map_err(|_| {
            PostrError::RubyRuntime("SPI tuple descriptor reported a negative column count".into())
        })
    }

    fn column_type_oid(&self, ordinal: usize) -> Result<pg_sys::Oid, PostrError> {
        self.check_ordinal_bounds(ordinal)?;
        let tuple_desc = self.tuple_desc()?;

        // SAFETY: `tuple_desc` is valid for the current SPI result and `ordinal` is in bounds.
        Ok(unsafe { pg_sys::SPI_gettypeid(tuple_desc, ordinal_to_i32(ordinal)?) })
    }

    fn column_name(&self, ordinal: usize) -> Result<String, PostrError> {
        self.check_ordinal_bounds(ordinal)?;
        let tuple_desc = self.tuple_desc()?;
        // SAFETY: `tuple_desc` is valid for the current SPI result and `ordinal` is in bounds.
        let name = unsafe { pg_sys::SPI_fname(tuple_desc, ordinal_to_i32(ordinal)?) };
        crate::pg_support::pg_allocated_cstr_to_string(name, "SPI column name")
    }

    fn row_datum(
        &self,
        row_index: usize,
        ordinal: usize,
    ) -> Result<Option<pg_sys::Datum>, PostrError> {
        self.check_row_bounds(row_index)?;
        self.check_ordinal_bounds(ordinal)?;

        let tuple_desc = self.tuple_desc()?;
        if self.table.is_null() {
            return Err(PostrError::NotFound(
                "SPI query did not produce a tuple table".into(),
            ));
        }
        let tuple_table = self.table;
        // SAFETY: `tuple_table` points at the active `SPI_tuptable`, `row_index` is in bounds,
        // and `ordinal` was validated against the current tuple descriptor.
        let heap_tuple =
            unsafe { std::slice::from_raw_parts((*tuple_table).vals, self.len())[row_index] };
        let mut is_null = false;
        // SAFETY: `heap_tuple` and `tuple_desc` describe the same current SPI row.
        let datum = unsafe {
            pg_sys::SPI_getbinval(
                heap_tuple,
                tuple_desc,
                ordinal_to_i32(ordinal)?,
                &raw mut is_null,
            )
        };

        if is_null { Ok(None) } else { Ok(Some(datum)) }
    }

    fn check_row_bounds(&self, row_index: usize) -> Result<(), PostrError> {
        if row_index < self.len() {
            Ok(())
        } else {
            Err(PostrError::NotFound(format!(
                "SPI query row {} was out of bounds for {} row(s)",
                row_index + 1,
                self.len()
            )))
        }
    }

    fn check_ordinal_bounds(&self, ordinal: usize) -> Result<(), PostrError> {
        let column_count = self.columns()?;
        if (1..=column_count).contains(&ordinal) {
            Ok(())
        } else {
            Err(PostrError::NotFound(format!(
                "SPI query column {ordinal} was out of bounds for {column_count} column(s)"
            )))
        }
    }

    fn tuple_desc(&self) -> Result<*mut pg_sys::TupleDescData, PostrError> {
        if self.table.is_null() {
            return Err(PostrError::NotFound(
                "SPI query did not produce a tuple table".into(),
            ));
        }
        let tuple_table = self.table;
        // SAFETY: `tuple_table` comes from `SPI_tuptable` for the current SPI query result.
        let tuple_desc = unsafe { (*tuple_table).tupdesc };
        if tuple_desc.is_null() {
            Err(PostrError::NotFound(
                "SPI query did not expose a tuple descriptor".into(),
            ))
        } else {
            Ok(tuple_desc)
        }
    }
}

fn execute_spi_query(
    query: &str,
    args: &mut RawSpiArgs,
    read_only: bool,
    limit: Option<c_long>,
) -> Result<RawSpiResult, PostrError> {
    let query = CString::new(query)
        .map_err(|_| PostrError::InvalidInput("Postr SQL may not contain NUL bytes".into()))?;
    // SAFETY: `SPI_tuptable` is scoped to the current SPI call and can be reset before execution.
    unsafe {
        pg_sys::SPI_tuptable = std::ptr::null_mut();
    }

    let status_code = if args.argtypes.is_empty() {
        // SAFETY: the SQL string is a valid `CString`, and the current backend is already inside
        // a live SPI connection opened by `Spi::connect` or `Spi::connect_mut`.
        unsafe { pg_sys::SPI_execute(query.as_ptr(), read_only, limit.unwrap_or(0)) }
    } else {
        // SAFETY: the SQL string and argument buffers remain valid for the duration of the call,
        // and the current backend is already inside a live SPI connection.
        unsafe {
            pg_sys::SPI_execute_with_args(
                query.as_ptr(),
                arg_count_i32(args.argtypes.len())?,
                args.argtypes.as_mut_ptr(),
                args.datums.as_mut_ptr(),
                args.nulls.as_ptr(),
                read_only,
                limit.unwrap_or(0),
            )
        }
    };
    Spi::check_status(status_code)?;

    // SAFETY: `SPI_tuptable` and `SPI_processed` describe the immediately preceding SPI call.
    let table = unsafe { pg_sys::SPI_tuptable };
    // SAFETY: when `SPI_tuptable` is null, `SPI_processed` still reports the processed row count.
    let row_count = unsafe {
        if table.is_null() {
            usize::try_from(pg_sys::SPI_processed).map_err(|_| {
                PostrError::RubyRuntime(
                    "SPI query reported a row count too large for this platform".into(),
                )
            })?
        } else {
            usize::try_from((*table).numvals).map_err(|_| {
                PostrError::RubyRuntime(
                    "SPI tuple table reported a row count too large for this platform".into(),
                )
            })?
        }
    };

    Ok(RawSpiResult { table, row_count })
}

/// Register the Ruby-visible `Postr` module and its helpers.
pub(crate) fn define(ruby: &Ruby) -> Result<(), PostrError> {
    let module = ruby
        .define_module("Postr")
        .map_err(|error| PostrError::RubyRuntime(error.to_string()))?;
    let error_class = module
        .define_error("Error", ruby.exception_runtime_error())
        .map_err(|error| PostrError::RubyRuntime(error.to_string()))?;
    module
        .define_error("DatabaseError", error_class)
        .map_err(|error| PostrError::RubyRuntime(error.to_string()))?;

    module
        .define_module_function("exec", function!(postr_exec, -1))
        .map_err(|error| PostrError::RubyRuntime(error.to_string()))?;
    module
        .define_module_function("select", function!(postr_select, -1))
        .map_err(|error| PostrError::RubyRuntime(error.to_string()))?;
    module
        .define_module_function("first", function!(postr_first, -1))
        .map_err(|error| PostrError::RubyRuntime(error.to_string()))?;
    module
        .define_module_function("value", function!(postr_value, -1))
        .map_err(|error| PostrError::RubyRuntime(error.to_string()))?;
    module
        .define_module_function("notice", function!(postr_notice, 1))
        .map_err(|error| PostrError::RubyRuntime(error.to_string()))?;
    module
        .define_module_function("warn", function!(postr_warn, 1))
        .map_err(|error| PostrError::RubyRuntime(error.to_string()))?;
    module
        .define_module_function("quote_ident", function!(postr_quote_ident, 1))
        .map_err(|error| PostrError::RubyRuntime(error.to_string()))?;
    module
        .define_module_function("transaction", function!(postr_transaction, 0))
        .map_err(|error| PostrError::RubyRuntime(error.to_string()))?;

    Ok(())
}

fn postr_exec(ruby: &Ruby, args: &[RubyValue]) -> Result<u64, MagnusError> {
    let request = QueryRequest::from_ruby_args(args)?;
    request.validate(ruby)?;

    catch_postgres_error_as_ruby(ruby, || {
        let runtime = RubyRuntime::from_current(ruby)
            .map_err(|error| postr_runtime_error(ruby, error.to_string()))?;
        let mapper = RubyTypeMapper::new(&runtime);
        let mut spi_args = request
            .build_spi_args(ruby, &mapper)
            .map_err(|error| postr_database_error(ruby, error.to_string()))?;
        let processed = Spi::connect_mut(|_client| {
            execute_spi_query(request.sql(), &mut spi_args, false, None).map(|result| result.len())
        })
        .map_err(|error| postr_database_error(ruby, error.to_string()))?;

        u64::try_from(processed)
            .map_err(|_| postr_database_error(ruby, "processed row count exceeded u64"))
    })
}

fn postr_select(ruby: &Ruby, args: &[RubyValue]) -> Result<RubyValue, MagnusError> {
    let request = QueryRequest::from_ruby_args(args)?;
    request.validate(ruby)?;

    catch_postgres_error_as_ruby(ruby, || {
        let runtime = RubyRuntime::from_current(ruby)
            .map_err(|error| postr_runtime_error(ruby, error.to_string()))?;
        let mapper = RubyTypeMapper::new(&runtime);
        let mut spi_args = request
            .build_spi_args(ruby, &mapper)
            .map_err(|error| postr_database_error(ruby, error.to_string()))?;
        let result: Result<RubyValue, PostrError> = Spi::connect_mut(|_client| {
            let table = execute_spi_query(request.sql(), &mut spi_args, false, None)?;
            let column_names = column_names(&table)?;

            if ruby.block_given() {
                for row_index in 0..table.len() {
                    let row = row_to_ruby_hash(&mapper, &table, row_index, &column_names)?;
                    let _: RubyValue = ruby.yield_value(row).map_err(ruby_execution_error)?;
                }

                Ok(ruby.qnil().as_value())
            } else {
                let rows = ruby.ary_new_capa(table.len());
                for row_index in 0..table.len() {
                    let row = row_to_ruby_hash(&mapper, &table, row_index, &column_names)?;
                    rows.push(row).map_err(ruby_execution_error)?;
                }

                Ok(rows.as_value())
            }
        });

        result.map_err(|error| postr_database_error(ruby, error.to_string()))
    })
}

fn postr_first(ruby: &Ruby, args: &[RubyValue]) -> Result<RubyValue, MagnusError> {
    let request = QueryRequest::from_ruby_args(args)?;
    request.validate(ruby)?;

    catch_postgres_error_as_ruby(ruby, || {
        let runtime = RubyRuntime::from_current(ruby)
            .map_err(|error| postr_runtime_error(ruby, error.to_string()))?;
        let mapper = RubyTypeMapper::new(&runtime);
        let mut spi_args = request
            .build_spi_args(ruby, &mapper)
            .map_err(|error| postr_database_error(ruby, error.to_string()))?;
        let result: Result<RubyValue, PostrError> = Spi::connect_mut(|_client| {
            let table = execute_spi_query(request.sql(), &mut spi_args, false, Some(1))?;
            first_row_to_ruby_value(&mapper, &table)
        });

        result.map_err(|error| postr_database_error(ruby, error.to_string()))
    })
}

fn postr_value(ruby: &Ruby, args: &[RubyValue]) -> Result<RubyValue, MagnusError> {
    let request = QueryRequest::from_ruby_args(args)?;
    request.validate(ruby)?;

    catch_postgres_error_as_ruby(ruby, || {
        let runtime = RubyRuntime::from_current(ruby)
            .map_err(|error| postr_runtime_error(ruby, error.to_string()))?;
        let mapper = RubyTypeMapper::new(&runtime);
        let mut spi_args = request
            .build_spi_args(ruby, &mapper)
            .map_err(|error| postr_database_error(ruby, error.to_string()))?;
        let result: Result<RubyValue, PostrError> = Spi::connect_mut(|_client| {
            let table = execute_spi_query(request.sql(), &mut spi_args, false, Some(1))?;
            first_column_to_ruby_value(&mapper, &table)
        });

        result.map_err(|error| postr_database_error(ruby, error.to_string()))
    })
}

#[expect(
    clippy::needless_pass_by_value,
    reason = "magnus converts Ruby string arguments into owned Rust Strings"
)]
fn postr_notice(ruby: &Ruby, message: String) -> Result<(), MagnusError> {
    validate_text_input(ruby, message.as_str(), "notice message")?;
    notice!("{message}");
    Ok(())
}

#[expect(
    clippy::needless_pass_by_value,
    reason = "magnus converts Ruby string arguments into owned Rust Strings"
)]
fn postr_warn(ruby: &Ruby, message: String) -> Result<(), MagnusError> {
    validate_text_input(ruby, message.as_str(), "warning message")?;
    warning!("{message}");
    Ok(())
}

#[expect(
    clippy::needless_pass_by_value,
    reason = "magnus converts Ruby string arguments into owned Rust Strings"
)]
fn postr_quote_ident(ruby: &Ruby, ident: String) -> Result<String, MagnusError> {
    validate_text_input(ruby, ident.as_str(), "identifier")?;
    Ok(quote_identifier(&ident))
}

fn postr_transaction(ruby: &Ruby) -> Result<RubyValue, MagnusError> {
    if !ruby.block_given() {
        return Err(MagnusError::new(
            ruby.exception_arg_error(),
            "Postr.transaction requires a block",
        ));
    }

    let block = ruby.block_proc()?;
    with_subtransaction(ruby, || block.call(()))
}

fn first_row_to_ruby_value(
    mapper: &RubyTypeMapper<'_>,
    table: &RawSpiResult,
) -> Result<RubyValue, PostrError> {
    if table.is_empty() {
        return Ok(mapper.runtime().ruby().qnil().as_value());
    }
    let column_names = column_names(table)?;

    Ok(row_to_ruby_hash(mapper, table, 0, &column_names)?.as_value())
}

fn first_column_to_ruby_value(
    mapper: &RubyTypeMapper<'_>,
    table: &RawSpiResult,
) -> Result<RubyValue, PostrError> {
    if table.is_empty() {
        return Ok(mapper.runtime().ruby().qnil().as_value());
    }
    if table.columns()? == 0 {
        return Ok(mapper.runtime().ruby().qnil().as_value());
    }

    mapper.datum_to_ruby_value(table.row_datum(0, 1)?, table.column_type_oid(1)?)
}

fn row_to_ruby_hash(
    mapper: &RubyTypeMapper<'_>,
    table: &RawSpiResult,
    row_index: usize,
    column_names: &[String],
) -> Result<RHash, PostrError> {
    let row = mapper.runtime().ruby().hash_new();

    for (index, name) in column_names.iter().enumerate() {
        let ordinal = index + 1;
        let value = mapper.datum_to_ruby_value(
            table.row_datum(row_index, ordinal)?,
            table.column_type_oid(ordinal)?,
        )?;
        row.aset(name.as_str(), value)
            .map_err(ruby_execution_error)?;
    }

    Ok(row)
}

fn column_names(table: &RawSpiResult) -> Result<Vec<String>, PostrError> {
    let column_count = table.columns()?;
    (1..=column_count)
        .map(|ordinal| table.column_name(ordinal))
        .collect::<Result<Vec<_>, _>>()
}

fn infer_query_param_type(
    ruby: &Ruby,
    value: RubyValue,
    value_context: &str,
) -> Result<pg_sys::Oid, PostrError> {
    if value.is_nil() {
        return Ok(pg_sys::UNKNOWNOID);
    }
    if value.is_kind_of(ruby.class_array()) {
        return infer_array_param_type(
            ruby,
            RArray::try_convert(value).map_err(ruby_execution_error)?,
            value_context,
        );
    }
    if value.is_kind_of(ruby.class_hash()) {
        return Ok(pg_sys::JSONBOID);
    }
    if value.is_kind_of(ruby.class_true_class()) || value.is_kind_of(ruby.class_false_class()) {
        return Ok(pg_sys::BOOLOID);
    }
    if value.is_kind_of(ruby.class_integer()) {
        return Ok(infer_integer_param_type(value));
    }
    if value.is_kind_of(ruby.class_float()) {
        return Ok(pg_sys::FLOAT8OID);
    }
    if value.is_kind_of(ruby.class_string()) || Symbol::from_value(value).is_some() {
        return Ok(pg_sys::TEXTOID);
    }
    if value.is_kind_of(ruby.class_time()) || value.is_kind_of(ruby_class(ruby, DATE_TIME_PATH)?) {
        return Ok(pg_sys::TIMESTAMPTZOID);
    }
    if value.is_kind_of(ruby_class(ruby, BIG_DECIMAL_PATH)?) {
        return Ok(pg_sys::NUMERICOID);
    }
    if value.is_kind_of(ruby_class(ruby, DATE_PATH)?) {
        return Ok(pg_sys::DATEOID);
    }
    if value.is_kind_of(ruby_class(ruby, POSTR_INTERVAL_PATH)?) {
        return Ok(pg_sys::INTERVALOID);
    }
    if value.is_kind_of(ruby_class(ruby, POSTR_UUID_PATH)?) {
        return Ok(pg_sys::UUIDOID);
    }
    if value.is_kind_of(ruby_class(ruby, POSTR_NETWORK_PATH)?) {
        return infer_network_param_type(value, value_context);
    }
    if value.is_kind_of(ruby_class(ruby, POSTR_RANGE_PATH)?) {
        return infer_range_param_type(value, value_context);
    }

    Err(PostrError::InvalidInput(format!(
        "{value_context} has Ruby class {} with no obvious PostgreSQL type; use Postr.param(value, \"type\")",
        ruby_class_name(value)
    )))
}

fn infer_integer_param_type(value: RubyValue) -> pg_sys::Oid {
    if i64::try_convert(value).is_ok() {
        pg_sys::INT8OID
    } else {
        pg_sys::NUMERICOID
    }
}

fn infer_network_param_type(
    value: RubyValue,
    value_context: &str,
) -> Result<pg_sys::Oid, PostrError> {
    let kind: String = value.funcall("kind", ()).map_err(ruby_execution_error)?;

    match kind.as_str() {
        "inet" => Ok(pg_sys::INETOID),
        "cidr" => Ok(pg_sys::CIDROID),
        _ => Err(PostrError::InvalidInput(format!(
            "{value_context} uses unsupported network kind {kind:?}"
        ))),
    }
}

fn infer_range_param_type(
    value: RubyValue,
    value_context: &str,
) -> Result<pg_sys::Oid, PostrError> {
    let subtype: String = value.funcall("subtype", ()).map_err(ruby_execution_error)?;
    let subtype_oid = resolve_type_name_oid(subtype.as_str(), value_context)?;

    match base_type_oid(subtype_oid) {
        pg_sys::INT4OID => Ok(pg_sys::INT4RANGEOID),
        pg_sys::INT8OID => Ok(pg_sys::INT8RANGEOID),
        pg_sys::NUMERICOID => Ok(pg_sys::NUMRANGEOID),
        pg_sys::DATEOID => Ok(pg_sys::DATERANGEOID),
        pg_sys::TIMESTAMPOID => Ok(pg_sys::TSRANGEOID),
        pg_sys::TIMESTAMPTZOID => Ok(pg_sys::TSTZRANGEOID),
        _ => Err(PostrError::InvalidInput(format!(
            "{value_context} uses range subtype {} with no obvious PostgreSQL range type; use Postr.param(value, \"range_type\")",
            type_name(subtype_oid)
        ))),
    }
}

fn infer_array_param_type(
    ruby: &Ruby,
    value: RArray,
    value_context: &str,
) -> Result<pg_sys::Oid, PostrError> {
    let element_type = infer_array_element_type(ruby, value, value_context)?.ok_or_else(|| {
        PostrError::InvalidInput(format!(
            "{value_context} is an empty array with no inferrable SQL element type; use Postr.param(value, \"type[]\")"
        ))
    })?;

    array_type_oid(element_type).ok_or_else(|| {
        PostrError::InvalidInput(format!(
            "{value_context} inferred SQL element type {} but PostgreSQL has no array type for it; use Postr.param(value, \"type[]\")",
            type_name(element_type)
        ))
    })
}

fn infer_array_element_type(
    ruby: &Ruby,
    value: RArray,
    value_context: &str,
) -> Result<Option<pg_sys::Oid>, PostrError> {
    let mut element_type = None;

    for index in 0..value.len() {
        let ruby_index = isize::try_from(index).map_err(|_| {
            PostrError::RubyRuntime(format!(
                "could not inspect nested Ruby array while inferring {value_context}"
            ))
        })?;
        let entry = value
            .entry::<RubyValue>(ruby_index)
            .map_err(ruby_execution_error)?;
        let candidate = if entry.is_nil() {
            None
        } else if entry.is_kind_of(ruby.class_array()) {
            infer_array_element_type(
                ruby,
                RArray::try_convert(entry).map_err(ruby_execution_error)?,
                value_context,
            )?
        } else {
            Some(infer_query_param_type(ruby, entry, value_context)?)
        };

        if let Some(candidate) = candidate {
            element_type = Some(match element_type {
                Some(existing) => merge_array_element_types(existing, candidate, value_context)?,
                None => candidate,
            });
        }
    }

    Ok(element_type)
}

fn merge_array_element_types(
    existing: pg_sys::Oid,
    candidate: pg_sys::Oid,
    value_context: &str,
) -> Result<pg_sys::Oid, PostrError> {
    if existing == candidate {
        return Ok(existing);
    }

    let existing = base_type_oid(existing);
    let candidate = base_type_oid(candidate);
    if existing == candidate {
        return Ok(existing);
    }

    let numeric_family = [pg_sys::INT8OID, pg_sys::FLOAT8OID, pg_sys::NUMERICOID];
    if numeric_family.contains(&existing) && numeric_family.contains(&candidate) {
        return Ok(pg_sys::NUMERICOID);
    }

    Err(PostrError::InvalidInput(format!(
        "{value_context} mixes incompatible array element types {} and {}; use Postr.param(value, \"type[]\")",
        type_name(existing),
        type_name(candidate)
    )))
}

fn ruby_class(ruby: &Ruby, path: &str) -> Result<RClass, PostrError> {
    ruby.eval(path).map_err(ruby_execution_error)
}

fn ruby_class_name(value: RubyValue) -> String {
    value.class().inspect()
}

fn type_name(type_oid: pg_sys::Oid) -> String {
    format_type_name(type_oid).unwrap_or_else(|_| format!("OID {type_oid}"))
}

fn validate_query_type_name(type_name: &str, value_context: &str) -> Result<(), PostrError> {
    if type_name.is_empty() {
        return Err(PostrError::InvalidInput(format!(
            "{value_context} must name a PostgreSQL type"
        )));
    }
    if type_name.contains('\0') {
        return Err(PostrError::InvalidInput(format!(
            "{value_context} may not contain NUL bytes"
        )));
    }

    Ok(())
}

#[expect(
    clippy::needless_pass_by_value,
    reason = "map_err receives owned Ruby exceptions from magnus"
)]
fn ruby_execution_error(error: MagnusError) -> PostrError {
    PostrError::RubyExecution(error.to_string())
}

fn validate_text_input(ruby: &Ruby, value: &str, label: &str) -> Result<(), MagnusError> {
    if value.contains('\0') {
        return Err(MagnusError::new(
            ruby.exception_arg_error(),
            format!("{label} may not contain NUL bytes"),
        ));
    }

    Ok(())
}

fn catch_postgres_error_as_ruby<T>(
    ruby: &Ruby,
    f: impl FnOnce() -> Result<T, MagnusError>,
) -> Result<T, MagnusError> {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(result) => result,
        Err(payload) => match payload.downcast::<CaughtError>() {
            Ok(caught) => {
                let message = format_caught_error(caught.as_ref());
                // SAFETY: after catching and handling a Postgres error, the backend must leave the
                // error subsystem before returning to normal execution.
                unsafe { pg_sys::FlushErrorState() };

                if matches!(caught.as_ref(), CaughtError::RustPanic { .. }) {
                    resume_unwind(caught);
                }

                Err(postr_database_error(ruby, message))
            }
            Err(payload) => resume_unwind(payload),
        },
    }
}

fn with_subtransaction<T>(
    ruby: &Ruby,
    f: impl FnOnce() -> Result<T, MagnusError>,
) -> Result<T, MagnusError> {
    // SAFETY: both globals are valid to read while running inside a live PostgreSQL backend.
    let old_context = unsafe { pg_sys::CurrentMemoryContext };
    // SAFETY: both globals are valid to read while running inside a live PostgreSQL backend.
    let old_owner = unsafe { pg_sys::CurrentResourceOwner };

    // SAFETY: `PostgreSQL` is executing inside an active backend transaction, so it is valid to
    // open an internal subtransaction and immediately switch back to the caller's memory context.
    unsafe {
        pg_sys::BeginInternalSubTransaction(std::ptr::null());
        pg_sys::MemoryContextSwitchTo(old_context);
    }

    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(Ok(value)) => {
            // SAFETY: the subtransaction is still active and should be committed before returning.
            unsafe {
                pg_sys::ReleaseCurrentSubTransaction();
                restore_postgres_context(old_context, old_owner);
            }
            Ok(value)
        }
        Ok(Err(error)) => {
            // SAFETY: Ruby raised an exception, so the helper must roll back the subtransaction
            // before propagating that exception back into Ruby.
            unsafe {
                pg_sys::RollbackAndReleaseCurrentSubTransaction();
                restore_postgres_context(old_context, old_owner);
            }
            Err(error)
        }
        Err(payload) => match payload.downcast::<CaughtError>() {
            Ok(caught) => {
                let message = format_caught_error(caught.as_ref());
                // SAFETY: the backend is resuming normal execution after catching an internal
                // Postgres error, so the error state must be flushed before subtransaction cleanup.
                unsafe {
                    pg_sys::FlushErrorState();
                    pg_sys::RollbackAndReleaseCurrentSubTransaction();
                    restore_postgres_context(old_context, old_owner);
                }

                if matches!(caught.as_ref(), CaughtError::RustPanic { .. }) {
                    resume_unwind(caught);
                }

                Err(postr_database_error(ruby, message))
            }
            Err(payload) => {
                // SAFETY: the subtransaction must not leak even when an unexpected Rust panic is
                // propagating outward.
                unsafe {
                    pg_sys::RollbackAndReleaseCurrentSubTransaction();
                    restore_postgres_context(old_context, old_owner);
                }
                resume_unwind(payload);
            }
        },
    }
}

/// # Safety
/// The caller must pass the exact memory context and resource owner that were active before
/// entering the current internal subtransaction.
unsafe fn restore_postgres_context(
    old_context: pg_sys::MemoryContext,
    old_owner: pg_sys::ResourceOwner,
) {
    // SAFETY: `restore_postgres_context` only switches back to the saved memory context and
    // resource owner captured before the subtransaction started.
    unsafe {
        pg_sys::MemoryContextSwitchTo(old_context);
        pg_sys::CurrentResourceOwner = old_owner;
    }
}

fn format_caught_error(caught: &CaughtError) -> String {
    crate::error::format_caught_error(caught)
}

fn postr_runtime_error(ruby: &Ruby, message: impl Into<String>) -> MagnusError {
    MagnusError::new(ruby.exception_runtime_error(), message.into())
}

fn postr_database_error(ruby: &Ruby, message: impl Into<String>) -> MagnusError {
    let class = ruby
        .eval(POSTR_DATABASE_ERROR_PATH)
        .unwrap_or_else(|_| ruby.exception_runtime_error());
    MagnusError::new(class, message.into())
}

fn spi_present_flag() -> c_char {
    c_char::from_ne_bytes([b' '])
}

fn spi_null_flag() -> c_char {
    c_char::from_ne_bytes([b'n'])
}

fn ordinal_to_i32(ordinal: usize) -> Result<i32, PostrError> {
    i32::try_from(ordinal).map_err(|_| {
        PostrError::RubyRuntime(format!("SPI column ordinal {ordinal} exceeded i32::MAX"))
    })
}

fn arg_count_i32(argument_count: usize) -> Result<i32, PostrError> {
    i32::try_from(argument_count).map_err(|_| {
        PostrError::RubyRuntime(format!(
            "SPI query argument count {argument_count} exceeded i32::MAX"
        ))
    })
}
