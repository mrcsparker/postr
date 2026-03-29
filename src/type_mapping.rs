//! `PostgreSQL` <-> Ruby value mapping for native `LANGUAGE ruby` calls.

use std::num::NonZeroUsize;

use magnus::{
    RArray, RHash, RString, Symbol, TryConvert, Value as RubyValue, r_hash::ForEach,
    value::ReprValue,
};
use pgrx::array::RawArray;
use pgrx::datum::{
    Date, Interval, RangeBound, RangeSubType, Time, TimeWithTimeZone, Timestamp,
    TimestampWithTimeZone, ToIsoString,
};
use pgrx::heap_tuple::PgHeapTuple;
use pgrx::prelude::*;
use pgrx::trigger_support::{PgTrigger, PgTriggerOperation};
use pgrx::{AllocatedByRust, AnyNumeric, Array, Inet, Json, JsonB, PgTupleDesc, Range, Uuid};

use crate::error::PostrError;
use crate::pg_support::{
    apply_domain_constraints, array_element_type_oid, base_type_oid, decode_datum,
    format_type_name, function_arg_datum, is_array_type, is_composite_type, is_enum_type,
    is_range_type, range_subtype_oid, scalar_text_to_datum,
};
use crate::runtime::RubyRuntime;

/// The `args` hash and `argv` array exposed to Ruby bodies.
pub(crate) struct RubyCallArguments {
    pub(crate) args: RHash,
    pub(crate) argv: RArray,
}

/// The Ruby-visible trigger context exposed to native `RETURNS trigger` functions.
pub(crate) struct RubyTriggerArguments {
    pub(crate) args: RHash,
    pub(crate) argv: RArray,
    pub(crate) trigger: RubyValue,
}

#[derive(Clone, Copy, Debug)]
enum SetReturnShape {
    Scalar { return_type: pg_sys::Oid },
    Composite,
}

struct MaterializedSetReturn<'a> {
    tuple_store: *mut pg_sys::Tuplestorestate,
    tuple_desc: PgTupleDesc<'a>,
    return_shape: SetReturnShape,
}

struct FlattenedRubyArray {
    dimensions: Vec<i32>,
    values: Vec<pg_sys::Datum>,
    nulls: Vec<bool>,
}

/// Convert `PostgreSQL` values into Ruby values and back for a single call.
pub(crate) struct RubyTypeMapper<'a> {
    runtime: &'a RubyRuntime<'a>,
}

impl<'a> RubyTypeMapper<'a> {
    /// Create a mapper for the current backend-local Ruby runtime.
    pub(crate) const fn new(runtime: &'a RubyRuntime<'a>) -> Self {
        Self { runtime }
    }

    /// Borrow the runtime used by this mapper.
    #[cfg_attr(
        test,
        expect(
            dead_code,
            reason = "unit tests exclude the backend-only Postr prelude"
        )
    )]
    pub(crate) const fn runtime(&self) -> &RubyRuntime<'a> {
        self.runtime
    }

    /// Convert `PostgreSQL` call arguments into the Ruby `args` hash and `argv` array.
    pub(crate) fn build_call_arguments(
        &self,
        fcinfo: pg_sys::FunctionCallInfo,
        argument_names: &[String],
        argument_types: &[pg_sys::Oid],
    ) -> Result<RubyCallArguments, PostrError> {
        let arg_hash = self.runtime.ruby().hash_new();
        let arg_list = self.runtime.ruby().ary_new();

        for (index, (name, type_oid)) in argument_names.iter().zip(argument_types).enumerate() {
            let value = self.datum_to_ruby_value(function_arg_datum(fcinfo, index), *type_oid)?;
            arg_hash
                .aset(name.as_str(), value)
                .map_err(|error| PostrError::RubyExecution(error.to_string()))?;
            arg_list
                .push(value)
                .map_err(|error| PostrError::RubyExecution(error.to_string()))?;
        }

        Ok(RubyCallArguments {
            args: arg_hash,
            argv: arg_list,
        })
    }

    /// Convert `PostgreSQL` trigger metadata into the Ruby trigger context.
    pub(crate) fn build_trigger_arguments(
        &self,
        trigger: &PgTrigger<'_>,
    ) -> Result<RubyTriggerArguments, PostrError> {
        let ruby = self.runtime.ruby();
        let arg_hash = ruby.hash_new();
        let trigger_argv = ruby.ary_new();
        for argument in trigger.extra_args().map_err(pg_trigger_error)? {
            trigger_argv
                .push(argument.as_str())
                .map_err(|error| PostrError::RubyExecution(error.to_string()))?;
        }

        let row_type_oid = relation_row_type_oid(trigger)?;
        let trigger_attributes = ruby.hash_new();
        set_trigger_attribute(
            trigger_attributes,
            "name",
            ruby.into_value(trigger.name().map_err(pg_trigger_error)?.to_owned()),
        )?;
        set_trigger_attribute(
            trigger_attributes,
            "op",
            ruby.into_value(trigger.op().map_err(pg_trigger_error)?.to_string()),
        )?;
        set_trigger_attribute(
            trigger_attributes,
            "when",
            ruby.into_value(trigger.when().map_err(pg_trigger_error)?.to_string()),
        )?;
        set_trigger_attribute(
            trigger_attributes,
            "level",
            ruby.into_value(trigger.level().to_string()),
        )?;
        set_trigger_attribute(
            trigger_attributes,
            "table_name",
            ruby.into_value(trigger.table_name().map_err(pg_trigger_error)?),
        )?;
        set_trigger_attribute(
            trigger_attributes,
            "table_schema",
            ruby.into_value(trigger.table_schema().map_err(pg_trigger_error)?),
        )?;
        set_trigger_attribute(trigger_attributes, "argv", trigger_argv.as_value())?;
        set_trigger_attribute(
            trigger_attributes,
            "new",
            trigger
                .new()
                .map(|tuple| self.trigger_tuple_to_ruby_value(tuple, row_type_oid))
                .transpose()?
                .unwrap_or_else(|| ruby.qnil().as_value()),
        )?;
        set_trigger_attribute(
            trigger_attributes,
            "old",
            trigger
                .old()
                .map(|tuple| self.trigger_tuple_to_ruby_value(tuple, row_type_oid))
                .transpose()?
                .unwrap_or_else(|| ruby.qnil().as_value()),
        )?;

        Ok(RubyTriggerArguments {
            args: arg_hash,
            argv: trigger_argv,
            trigger: self.runtime.build_trigger_context(trigger_attributes)?,
        })
    }

    /// Convert a Ruby return value into a `PostgreSQL` datum.
    pub(crate) fn ruby_value_to_datum(
        &self,
        fcinfo: pg_sys::FunctionCallInfo,
        return_type: pg_sys::Oid,
        value: RubyValue,
    ) -> Result<pg_sys::Datum, PostrError> {
        if return_type == pg_sys::VOIDOID {
            return Ok(pgrx::pg_return_void());
        }

        if return_type == pg_sys::RECORDOID {
            let Some(datum) = self.ruby_record_value_to_option_datum(fcinfo, value)? else {
                // SAFETY: `PostgreSQL` provided `fcinfo` for the active function call.
                return Ok(unsafe { pgrx::pg_return_null(fcinfo) });
            };

            return Ok(datum);
        }

        let Some(datum) =
            self.ruby_value_to_option_datum(return_type, value, "LANGUAGE ruby return value")?
        else {
            // SAFETY: `PostgreSQL` provided `fcinfo` for the active function call.
            return Ok(unsafe { pgrx::pg_return_null(fcinfo) });
        };

        Ok(datum)
    }

    /// Convert a Ruby value into an optionally-null datum for a known `PostgreSQL` type.
    #[cfg_attr(
        test,
        expect(
            dead_code,
            reason = "backend-only Postr prelude is excluded from lib tests"
        )
    )]
    pub(crate) fn ruby_value_to_typed_option_datum(
        &self,
        type_oid: pg_sys::Oid,
        value: RubyValue,
        value_context: &str,
    ) -> Result<Option<pg_sys::Datum>, PostrError> {
        self.ruby_value_to_option_datum(type_oid, value, value_context)
    }

    /// Convert the Ruby return value from a native trigger function into a trigger datum.
    pub(crate) fn ruby_value_to_trigger_datum(
        &self,
        trigger: &PgTrigger<'_>,
        value: RubyValue,
    ) -> Result<pg_sys::Datum, PostrError> {
        if trigger.event().fired_for_statement() {
            return Ok(trigger_null_datum());
        }

        if value.is_nil() {
            return Self::default_trigger_datum(trigger);
        }

        if trigger_skip_requested(value)? {
            return Ok(trigger_null_datum());
        }

        let row_hash = coerce_row_hash(
            value,
            "LANGUAGE ruby trigger functions must return nil, false, :skip, or a row hash",
        )?;

        self.trigger_hash_to_datum(trigger, row_hash)
    }

    /// Materialize a Ruby `SETOF` result into `PostgreSQL`'s tuplestore.
    pub(crate) fn materialize_setof_result(
        &self,
        fcinfo: pg_sys::FunctionCallInfo,
        return_type: pg_sys::Oid,
        values: RArray,
    ) -> Result<pg_sys::Datum, PostrError> {
        let materialized = prepare_materialized_set_return(fcinfo, return_type)?;

        for index in 0..values.len() {
            let value = values
                .entry::<RubyValue>(index.cast_signed())
                .map_err(|error| PostrError::RubyExecution(error.to_string()))?;

            match materialized.return_shape {
                SetReturnShape::Scalar { return_type } => {
                    let value_context = format!("LANGUAGE ruby SETOF return row {}", index + 1);
                    let datum = self.ruby_value_to_option_datum(
                        return_type,
                        value,
                        value_context.as_str(),
                    )?;
                    let mut datums = [datum.unwrap_or_else(trigger_null_datum)];
                    let mut nulls = [datum.is_none()];

                    // SAFETY: `InitMaterializedSRF` created `tuple_store`, and scalar `SETOF`
                    // results always materialize exactly one column per row.
                    unsafe {
                        pg_sys::tuplestore_putvalues(
                            materialized.tuple_store,
                            materialized.tuple_desc.as_ptr(),
                            datums.as_mut_ptr(),
                            nulls.as_mut_ptr(),
                        );
                    }
                }
                SetReturnShape::Composite => {
                    let row_hash = coerce_row_hash(
                        value,
                        "LANGUAGE ruby SETOF composite functions must yield row hashes keyed by column name",
                    )?;
                    let row_context = format!("LANGUAGE ruby SETOF return row {}", index + 1);
                    let row = self.row_hash_to_heap_tuple(
                        &materialized.tuple_desc,
                        row_hash,
                        row_context.as_str(),
                    )?;

                    // SAFETY: `row` matches `tuple_desc`, and `tuple_store` is owned by the
                    // current set-returning function invocation.
                    unsafe {
                        pg_sys::tuplestore_puttuple(materialized.tuple_store, row.into_pg());
                    }
                }
            }
        }

        Ok(pg_sys::Datum::from(0))
    }

    pub(crate) fn datum_to_ruby_value(
        &self,
        datum: Option<pg_sys::Datum>,
        type_oid: pg_sys::Oid,
    ) -> Result<RubyValue, PostrError> {
        let Some(datum) = datum else {
            return Ok(self.runtime.ruby().qnil().as_value());
        };

        let ruby = self.runtime.ruby();
        let base_type = base_type_oid(type_oid);

        match base_type {
            pg_sys::BOOLOID => Ok(ruby.into_value(decode_datum::<bool>(datum, type_oid)?)),
            pg_sys::INT2OID => Ok(ruby.into_value(decode_datum::<i16>(datum, type_oid)?)),
            pg_sys::INT4OID => Ok(ruby.into_value(decode_datum::<i32>(datum, type_oid)?)),
            pg_sys::INT8OID => Ok(ruby.into_value(decode_datum::<i64>(datum, type_oid)?)),
            pg_sys::FLOAT4OID => Ok(ruby.into_value(decode_datum::<f32>(datum, type_oid)?)),
            pg_sys::FLOAT8OID => Ok(ruby.into_value(decode_datum::<f64>(datum, type_oid)?)),
            pg_sys::NUMERICOID => self.runtime.build_numeric(
                decode_datum::<AnyNumeric>(datum, type_oid)?
                    .to_string()
                    .as_str(),
            ),
            pg_sys::DATEOID => self.runtime.build_date(
                decode_datum::<Date>(datum, type_oid)?
                    .to_iso_string()
                    .as_str(),
            ),
            pg_sys::TIMESTAMPOID => self.runtime.build_timestamp(
                decode_datum::<Timestamp>(datum, type_oid)?
                    .to_iso_string()
                    .as_str(),
            ),
            pg_sys::TIMESTAMPTZOID => self.runtime.build_timestamp(
                decode_datum::<TimestampWithTimeZone>(datum, type_oid)?
                    .to_iso_string()
                    .as_str(),
            ),
            pg_sys::TIMEOID => self.runtime.build_time(
                decode_datum::<Time>(datum, type_oid)?
                    .to_iso_string()
                    .as_str(),
            ),
            pg_sys::TIMETZOID => self.runtime.build_time_with_timezone(
                decode_datum::<TimeWithTimeZone>(datum, type_oid)?
                    .to_iso_string()
                    .as_str(),
            ),
            pg_sys::INTERVALOID => {
                let interval = decode_datum::<Interval>(datum, type_oid)?;
                self.runtime
                    .build_interval(interval.months(), interval.days(), interval.micros())
            }
            pg_sys::INETOID => self.datum_to_ruby_network_value(datum, type_oid, "inet"),
            pg_sys::CIDROID => self.datum_to_ruby_network_value(datum, type_oid, "cidr"),
            pg_sys::UUIDOID => self
                .runtime
                .build_uuid(decode_datum::<Uuid>(datum, type_oid)?.to_string().as_str()),
            pg_sys::JSONOID => self
                .runtime
                .serialize_json(&decode_datum::<Json>(datum, type_oid)?.0),
            pg_sys::JSONBOID => self
                .runtime
                .serialize_json(&decode_datum::<JsonB>(datum, type_oid)?.0),
            pg_sys::BYTEAOID => Ok(binary_string_from_bytes(
                self.runtime.ruby(),
                decode_datum::<Vec<u8>>(datum, type_oid)?.as_slice(),
            )
            .as_value()),
            pg_sys::RECORDOID => self.datum_to_ruby_record_value(datum),
            _ if is_enum_type(type_oid) => self.enum_datum_to_ruby_value(datum, type_oid),
            _ if is_range_type(type_oid) => self.datum_to_ruby_range_value(datum, type_oid),
            _ if is_array_type(type_oid) => self.datum_to_ruby_array_value(datum, type_oid),
            _ if is_composite_type(type_oid) => self.datum_to_ruby_composite_value(datum, type_oid),
            _ => Ok(ruby.into_value(datum_to_output_text(datum, type_oid)?)),
        }
    }

    fn default_trigger_datum(trigger: &PgTrigger<'_>) -> Result<pg_sys::Datum, PostrError> {
        Ok(Self::default_trigger_tuple(trigger)?
            .and_then(PgHeapTuple::into_trigger_datum)
            .unwrap_or_else(trigger_null_datum))
    }

    fn default_trigger_tuple<'trigger>(
        trigger: &'trigger PgTrigger<'trigger>,
    ) -> Result<Option<PgHeapTuple<'trigger, AllocatedByPostgres>>, PostrError> {
        match trigger.op().map_err(pg_trigger_error)? {
            PgTriggerOperation::Insert | PgTriggerOperation::Update => Ok(trigger.new()),
            PgTriggerOperation::Delete => Ok(trigger.old()),
            PgTriggerOperation::Truncate => Ok(None),
        }
    }

    fn trigger_hash_to_datum(
        &self,
        trigger: &PgTrigger<'_>,
        row_hash: RHash,
    ) -> Result<pg_sys::Datum, PostrError> {
        let row_type_oid = relation_row_type_oid(trigger)?;
        let base_tuple = Self::default_trigger_tuple(trigger)?.ok_or_else(|| {
            PostrError::InvalidInput(
                "LANGUAGE ruby statement triggers cannot return row values".into(),
            )
        })?;
        let tuple_desc = PgTupleDesc::for_composite_type_by_oid(row_type_oid).ok_or_else(|| {
            PostrError::RubyRuntime(format!(
                "could not resolve tuple descriptor for trigger row type OID {row_type_oid}"
            ))
        })?;
        let mut replacement_values = vec![trigger_null_datum(); tuple_desc.len()];
        let mut replacement_nulls = vec![false; tuple_desc.len()];
        let mut replacement_flags = vec![false; tuple_desc.len()];

        for (column_name, value) in row_hash_updates(row_hash)? {
            let (attribute_index, attribute) =
                find_tuple_attribute(&tuple_desc, column_name.as_str()).ok_or_else(|| {
                    PostrError::InvalidInput(format!(
                        "trigger row contains unknown column {column_name:?}"
                    ))
                })?;
            if attribute.attgenerated != 0 {
                return Err(PostrError::InvalidInput(format!(
                    "trigger row cannot assign generated column {column_name:?}"
                )));
            }

            let value_context = format!("trigger row column {column_name:?}");
            let datum = self.ruby_value_to_option_datum(
                attribute.type_oid().value(),
                value,
                value_context.as_str(),
            )?;
            replacement_values[attribute_index] = datum.unwrap_or_else(trigger_null_datum);
            replacement_nulls[attribute_index] = datum.is_none();
            replacement_flags[attribute_index] = true;
        }

        // SAFETY: `base_tuple` and `tuple_desc` both describe the current trigger relation row,
        // and the replacement arrays have one slot per user-visible attribute.
        let modified_heap_tuple = unsafe {
            pg_sys::heap_modify_tuple(
                base_tuple.into_pg(),
                tuple_desc.as_ptr(),
                replacement_values.as_mut_ptr(),
                replacement_nulls.as_mut_ptr(),
                replacement_flags.as_mut_ptr(),
            )
        };
        // SAFETY: `heap_modify_tuple` returned a tuple matching `tuple_desc`.
        let heap_tuple = unsafe { PgHeapTuple::from_heap_tuple(tuple_desc, modified_heap_tuple) };

        Ok(heap_tuple
            .into_trigger_datum()
            .unwrap_or_else(trigger_null_datum))
    }

    fn row_hash_to_heap_tuple<'b>(
        &self,
        tuple_desc: &PgTupleDesc<'b>,
        row_hash: RHash,
        row_context: &str,
    ) -> Result<PgHeapTuple<'b, AllocatedByRust>, PostrError> {
        let mut datums = vec![None; tuple_desc.len()];

        for (column_name, value) in row_hash_updates(row_hash)? {
            let (attribute_index, attribute) =
                find_tuple_attribute(tuple_desc, column_name.as_str()).ok_or_else(|| {
                    PostrError::InvalidInput(format!(
                        "{row_context} contains unknown column {column_name:?}"
                    ))
                })?;
            if attribute.attgenerated != 0 {
                return Err(PostrError::InvalidInput(format!(
                    "{row_context} cannot assign generated column {column_name:?}"
                )));
            }

            let value_context = format!("{row_context} column {column_name:?}");
            datums[attribute_index] = self.ruby_value_to_option_datum(
                attribute.type_oid().value(),
                value,
                value_context.as_str(),
            )?;
        }

        // SAFETY: every datum in `datums` was converted for the corresponding tuple descriptor
        // attribute, and the vector length matches the tuple descriptor length.
        unsafe {
            PgHeapTuple::from_datums(tuple_desc.clone(), datums)
                .map_err(|error| PostrError::RubyRuntime(error.to_string()))
        }
    }

    fn trigger_tuple_to_ruby_value(
        &self,
        tuple: PgHeapTuple<'_, AllocatedByPostgres>,
        row_type_oid: pg_sys::Oid,
    ) -> Result<RubyValue, PostrError> {
        let composite_datum = tuple.into_composite_datum().ok_or_else(|| {
            PostrError::RubyRuntime("failed to materialize trigger row as a composite datum".into())
        })?;
        self.datum_to_ruby_value(Some(composite_datum), row_type_oid)
    }

    fn enum_datum_to_ruby_value(
        &self,
        datum: pg_sys::Datum,
        type_oid: pg_sys::Oid,
    ) -> Result<RubyValue, PostrError> {
        let enum_oid = u32::try_from(datum.value()).map_err(|_| {
            PostrError::RubyRuntime(format!(
                "could not decode enum datum for {}",
                format_type_name(type_oid).unwrap_or_else(|_| format!("OID {type_oid}"))
            ))
        })?;
        let (label, _, _) = pgrx::enum_helper::lookup_enum_by_oid(enum_oid.into());

        Ok(self.runtime.ruby().to_symbol(label.as_str()).as_value())
    }

    fn datum_to_ruby_network_value(
        &self,
        datum: pg_sys::Datum,
        type_oid: pg_sys::Oid,
        kind: &str,
    ) -> Result<RubyValue, PostrError> {
        self.runtime
            .build_network(decode_datum::<Inet>(datum, type_oid)?.0.as_str(), kind)
    }

    fn datum_to_ruby_range_value(
        &self,
        datum: pg_sys::Datum,
        type_oid: pg_sys::Oid,
    ) -> Result<RubyValue, PostrError> {
        let subtype_oid = range_subtype_oid(type_oid).ok_or_else(|| {
            PostrError::RubyRuntime(format!(
                "could not resolve range subtype for {}",
                format_type_name(type_oid).unwrap_or_else(|_| format!("OID {type_oid}"))
            ))
        })?;

        match base_type_oid(subtype_oid) {
            pg_sys::INT4OID => self
                .build_ruby_range_value(decode_datum::<Range<i32>>(datum, type_oid)?, subtype_oid),
            pg_sys::INT8OID => self
                .build_ruby_range_value(decode_datum::<Range<i64>>(datum, type_oid)?, subtype_oid),
            pg_sys::NUMERICOID => self.build_ruby_range_value(
                decode_datum::<Range<AnyNumeric>>(datum, type_oid)?,
                subtype_oid,
            ),
            pg_sys::DATEOID => self
                .build_ruby_range_value(decode_datum::<Range<Date>>(datum, type_oid)?, subtype_oid),
            pg_sys::TIMESTAMPOID => self.build_ruby_range_value(
                decode_datum::<Range<Timestamp>>(datum, type_oid)?,
                subtype_oid,
            ),
            pg_sys::TIMESTAMPTZOID => self.build_ruby_range_value(
                decode_datum::<Range<TimestampWithTimeZone>>(datum, type_oid)?,
                subtype_oid,
            ),
            _ => Ok(self
                .runtime
                .ruby()
                .into_value(datum_to_output_text(datum, type_oid)?)),
        }
    }

    fn build_ruby_range_value<T>(
        &self,
        range: Range<T>,
        subtype_oid: pg_sys::Oid,
    ) -> Result<RubyValue, PostrError>
    where
        T: RangeSubType,
    {
        let subtype_name = format_type_name(subtype_oid)?;
        let ruby = self.runtime.ruby();
        let Some((lower, upper)) = range.into_inner() else {
            return self.runtime.build_range(
                ruby.qnil().as_value(),
                ruby.qnil().as_value(),
                false,
                false,
                true,
                subtype_name.as_str(),
            );
        };
        let (lower, lower_inclusive) = self.range_bound_to_ruby_value(lower, subtype_oid)?;
        let (upper, upper_inclusive) = self.range_bound_to_ruby_value(upper, subtype_oid)?;

        self.runtime.build_range(
            lower,
            upper,
            lower_inclusive,
            upper_inclusive,
            false,
            subtype_name.as_str(),
        )
    }

    fn range_bound_to_ruby_value<T>(
        &self,
        bound: RangeBound<T>,
        subtype_oid: pg_sys::Oid,
    ) -> Result<(RubyValue, bool), PostrError>
    where
        T: RangeSubType,
    {
        match bound {
            RangeBound::Infinite => Ok((self.runtime.ruby().qnil().as_value(), false)),
            RangeBound::Inclusive(value) => {
                let datum = value.into_datum().ok_or_else(|| {
                    PostrError::RubyRuntime(format!(
                        "failed to materialize inclusive range bound for {}",
                        format_type_name(subtype_oid)
                            .unwrap_or_else(|_| format!("OID {subtype_oid}"))
                    ))
                })?;
                Ok((self.datum_to_ruby_value(Some(datum), subtype_oid)?, true))
            }
            RangeBound::Exclusive(value) => {
                let datum = value.into_datum().ok_or_else(|| {
                    PostrError::RubyRuntime(format!(
                        "failed to materialize exclusive range bound for {}",
                        format_type_name(subtype_oid)
                            .unwrap_or_else(|_| format!("OID {subtype_oid}"))
                    ))
                })?;
                Ok((self.datum_to_ruby_value(Some(datum), subtype_oid)?, false))
            }
        }
    }

    fn ruby_value_to_option_datum(
        &self,
        type_oid: pg_sys::Oid,
        value: RubyValue,
        value_context: &str,
    ) -> Result<Option<pg_sys::Datum>, PostrError> {
        if value.is_nil() {
            return apply_domain_constraints(None, type_oid, value_context);
        }

        let base_type = base_type_oid(type_oid);
        let datum = match type_oid {
            pg_sys::JSONOID => Json(self.runtime.deserialize_json(value)?)
                .into_datum()
                .ok_or_else(|| PostrError::RubyExecution("failed to build a json datum".into()))?,
            pg_sys::JSONBOID => JsonB(self.runtime.deserialize_json(value)?)
                .into_datum()
                .ok_or_else(|| PostrError::RubyExecution("failed to build a jsonb datum".into()))?,
            _ if is_array_type(type_oid) => self.ruby_array_to_datum(type_oid, value)?,
            _ if is_composite_type(type_oid) => self.ruby_composite_to_datum(type_oid, value)?,
            _ if base_type == pg_sys::BYTEAOID => {
                Self::ruby_bytea_to_datum(type_oid, value, value_context)?
            }
            _ if matches!(base_type, pg_sys::JSONOID | pg_sys::JSONBOID) => {
                let text = serde_json::to_string(&self.runtime.deserialize_json(value)?)?;
                scalar_text_to_datum(&text, base_type, type_oid, value_context)?
            }
            _ => {
                let scalar_type = format_type_name(base_type)?;
                let text = self.runtime.scalar_text(value, scalar_type.as_str())?;
                let text = text.ok_or_else(|| {
                    PostrError::RubyExecution("Ruby returned null for a non-nullable value".into())
                })?;
                scalar_text_to_datum(&text, base_type, type_oid, value_context)?
            }
        };

        apply_domain_constraints(Some(datum), type_oid, value_context)
    }

    fn ruby_record_value_to_option_datum(
        &self,
        fcinfo: pg_sys::FunctionCallInfo,
        value: RubyValue,
    ) -> Result<Option<pg_sys::Datum>, PostrError> {
        if value.is_nil() {
            return Ok(None);
        }

        let row_hash = coerce_row_hash(
            value,
            "LANGUAGE ruby functions returning record must return a row hash keyed by column name",
        )?;
        let tuple_desc = resolve_call_result_tuple_desc(fcinfo)?;
        let heap_tuple = self.row_hash_to_heap_tuple(
            &tuple_desc,
            row_hash,
            "LANGUAGE ruby record return value",
        )?;

        heap_tuple
            .into_datum()
            .ok_or_else(|| {
                PostrError::RubyRuntime(
                    "failed to materialize a record datum for the current call context".into(),
                )
            })
            .map(Some)
    }

    fn ruby_bytea_to_datum(
        type_oid: pg_sys::Oid,
        value: RubyValue,
        value_context: &str,
    ) -> Result<pg_sys::Datum, PostrError> {
        let ruby_string = RString::try_convert(value).map_err(|_| {
            PostrError::InvalidInput(format!(
                "LANGUAGE ruby functions returning {} must return a Ruby String",
                format_type_name(type_oid).unwrap_or_else(|_| format!("OID {type_oid}"))
            ))
        })?;
        // SAFETY: the byte slice is copied into a Rust-owned buffer before Ruby can mutate or
        // free the original string storage.
        let bytes = unsafe { ruby_string.as_slice() }.to_vec();
        let text = bytea_input_text(bytes.as_slice());

        scalar_text_to_datum(&text, base_type_oid(type_oid), type_oid, value_context)
    }

    fn datum_to_ruby_array_value(
        &self,
        datum: pg_sys::Datum,
        type_oid: pg_sys::Oid,
    ) -> Result<RubyValue, PostrError> {
        let element_type = array_element_type_oid(type_oid).ok_or_else(|| {
            PostrError::RubyRuntime(format!(
                "could not resolve array element type for {}",
                format_type_name(type_oid).unwrap_or_else(|_| format!("OID {type_oid}"))
            ))
        })?;
        let array = decode_datum::<Array<pg_sys::Datum>>(datum, type_oid)?;
        let flattened = array.iter().collect::<Vec<_>>();
        // SAFETY: `array` was decoded from a live PostgreSQL array datum for this call.
        let raw_array = unsafe { RawArray::from_array(array) }.ok_or_else(|| {
            PostrError::RubyRuntime(format!(
                "failed to inspect array dimensions for {}",
                format_type_name(type_oid).unwrap_or_else(|_| format!("OID {type_oid}"))
            ))
        })?;
        let dimensions = raw_array
            .dims()
            .iter()
            .map(|&dimension| {
                usize::try_from(dimension).map_err(|_| {
                    PostrError::RubyRuntime(format!(
                        "array dimension {dimension} is invalid for {}",
                        format_type_name(type_oid).unwrap_or_else(|_| format!("OID {type_oid}"))
                    ))
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        let mut cursor = 0;
        let ruby_array = self.build_nested_ruby_array(
            dimensions.as_slice(),
            flattened.as_slice(),
            &mut cursor,
            element_type,
        )?;

        if cursor != flattened.len() {
            return Err(PostrError::RubyRuntime(format!(
                "array dimension mismatch while decoding {}",
                format_type_name(type_oid)?
            )));
        }

        Ok(ruby_array.as_value())
    }

    fn datum_to_ruby_composite_value(
        &self,
        datum: pg_sys::Datum,
        type_oid: pg_sys::Oid,
    ) -> Result<RubyValue, PostrError> {
        let tuple_desc = PgTupleDesc::for_composite_type_by_oid(base_type_oid(type_oid))
            .ok_or_else(|| {
                PostrError::RubyRuntime(format!(
                    "could not resolve tuple descriptor for {}",
                    format_type_name(type_oid).unwrap_or_else(|_| format!("OID {type_oid}"))
                ))
            })?;
        let heap_tuple = pgrx::composite_row_type_make_tuple(datum);
        self.row_tuple_to_ruby_value(heap_tuple.as_ptr(), &tuple_desc)
    }

    fn datum_to_ruby_record_value(&self, datum: pg_sys::Datum) -> Result<RubyValue, PostrError> {
        let heap_tuple = pgrx::composite_row_type_make_tuple(datum);
        // SAFETY: `composite_row_type_make_tuple` detoasted the live composite datum and stored
        // its header in `t_data`, so PostgreSQL can recover the runtime record type and typmod.
        let tuple_type = unsafe { pgrx::heap_tuple_header_get_type_id(heap_tuple.t_data) };
        // SAFETY: `t_data` is the same live tuple header described above.
        let tuple_typmod = unsafe { pgrx::heap_tuple_header_get_typmod(heap_tuple.t_data) };
        let tuple_desc = resolve_record_argument_tuple_desc(tuple_type, tuple_typmod)?;

        self.row_tuple_to_ruby_value(heap_tuple.as_ptr(), &tuple_desc)
    }

    fn row_tuple_to_ruby_value(
        &self,
        heap_tuple: *mut pg_sys::HeapTupleData,
        tuple_desc: &PgTupleDesc<'_>,
    ) -> Result<RubyValue, PostrError> {
        let row = self.runtime.ruby().hash_new();

        for (index, attribute) in tuple_desc.iter().enumerate() {
            if attribute.attisdropped {
                continue;
            }

            let attno = NonZeroUsize::new(index + 1).ok_or_else(|| {
                PostrError::RubyRuntime("composite attribute index overflowed".into())
            })?;
            // SAFETY: `heap_tuple` is a live row matching `tuple_desc`, and `attno` is in bounds
            // for the current tuple descriptor.
            let field_value =
                unsafe { pgrx::heap_getattr_raw(heap_tuple, attno, tuple_desc.as_ptr()) };
            let ruby_value = self.datum_to_ruby_value(field_value, attribute.type_oid().value())?;
            row.aset(attribute.name(), ruby_value)
                .map_err(|error| PostrError::RubyExecution(error.to_string()))?;
        }

        Ok(row.as_value())
    }

    fn build_nested_ruby_array(
        &self,
        dimensions: &[usize],
        values: &[Option<pg_sys::Datum>],
        cursor: &mut usize,
        element_type: pg_sys::Oid,
    ) -> Result<RArray, PostrError> {
        let ruby_array = self
            .runtime
            .ruby()
            .ary_new_capa(dimensions.first().copied().unwrap_or(0));

        let Some((&dimension, remaining_dimensions)) = dimensions.split_first() else {
            return Ok(ruby_array);
        };

        if remaining_dimensions.is_empty() {
            for _ in 0..dimension {
                let value = *values.get(*cursor).ok_or_else(|| {
                    PostrError::RubyRuntime(
                        "array decoder ran out of values before satisfying dimensions".into(),
                    )
                })?;
                ruby_array
                    .push(self.datum_to_ruby_value(value, element_type)?)
                    .map_err(|error| PostrError::RubyExecution(error.to_string()))?;
                *cursor += 1;
            }
        } else {
            for _ in 0..dimension {
                ruby_array
                    .push(self.build_nested_ruby_array(
                        remaining_dimensions,
                        values,
                        cursor,
                        element_type,
                    )?)
                    .map_err(|error| PostrError::RubyExecution(error.to_string()))?;
            }
        }

        Ok(ruby_array)
    }

    fn ruby_array_to_datum(
        &self,
        type_oid: pg_sys::Oid,
        value: RubyValue,
    ) -> Result<pg_sys::Datum, PostrError> {
        let ruby_array = RArray::try_convert(value).map_err(|_| {
            PostrError::InvalidInput(format!(
                "LANGUAGE ruby functions returning {} must return a Ruby Array",
                format_type_name(type_oid).unwrap_or_else(|_| format!("OID {type_oid}"))
            ))
        })?;
        let element_type = array_element_type_oid(type_oid).ok_or_else(|| {
            PostrError::RubyRuntime(format!(
                "could not resolve array element type for {}",
                format_type_name(type_oid).unwrap_or_else(|_| format!("OID {type_oid}"))
            ))
        })?;
        let flattened = self.flatten_ruby_array(ruby_array, element_type)?;
        let (element_length, element_by_value, element_alignment) = array_type_layout(element_type);
        let mut dimensions = flattened.dimensions;
        let dimension_count = i32::try_from(dimensions.len()).map_err(|_| {
            PostrError::InvalidInput(
                "LANGUAGE ruby arrays may not exceed PostgreSQL dimension limits".into(),
            )
        })?;
        let mut lower_bounds = vec![1_i32; dimensions.len()];
        let array_ptr = if flattened.values.is_empty() {
            // SAFETY: `element_type` is the validated element OID for `type_oid`.
            unsafe { pg_sys::construct_empty_array(element_type) }
        } else {
            // SAFETY: every datum/null flag pair was built for `element_type`, and the dimensions
            // were validated to match a rectangular Ruby array.
            unsafe {
                pg_sys::construct_md_array(
                    flattened.values.as_ptr().cast_mut(),
                    flattened.nulls.as_ptr().cast_mut(),
                    dimension_count,
                    dimensions.as_mut_ptr(),
                    lower_bounds.as_mut_ptr(),
                    element_type,
                    element_length,
                    element_by_value,
                    element_alignment,
                )
            }
        };

        Ok(pg_sys::Datum::from(array_ptr))
    }

    fn ruby_composite_to_datum(
        &self,
        type_oid: pg_sys::Oid,
        value: RubyValue,
    ) -> Result<pg_sys::Datum, PostrError> {
        let row_hash = coerce_row_hash(
            value,
            format!(
                "LANGUAGE ruby functions returning {} must return a row hash keyed by column name",
                format_type_name(type_oid)?
            )
            .as_str(),
        )?;
        let tuple_desc = PgTupleDesc::for_composite_type_by_oid(base_type_oid(type_oid))
            .ok_or_else(|| {
                PostrError::RubyRuntime(format!(
                    "could not resolve tuple descriptor for {}",
                    format_type_name(type_oid).unwrap_or_else(|_| format!("OID {type_oid}"))
                ))
            })?;
        let heap_tuple = self.row_hash_to_heap_tuple(
            &tuple_desc,
            row_hash,
            "LANGUAGE ruby composite return value",
        )?;

        heap_tuple.into_composite_datum().ok_or_else(|| {
            PostrError::RubyRuntime(format!(
                "failed to materialize composite datum for {}",
                format_type_name(type_oid).unwrap_or_else(|_| format!("OID {type_oid}"))
            ))
        })
    }

    fn flatten_ruby_array(
        &self,
        ruby_array: RArray,
        element_type: pg_sys::Oid,
    ) -> Result<FlattenedRubyArray, PostrError> {
        let mut flattened = FlattenedRubyArray {
            dimensions: Vec::new(),
            values: Vec::new(),
            nulls: Vec::new(),
        };
        self.flatten_ruby_array_dimension(ruby_array, element_type, 0, &mut flattened)?;
        Ok(flattened)
    }

    fn flatten_ruby_array_dimension(
        &self,
        ruby_array: RArray,
        element_type: pg_sys::Oid,
        depth: usize,
        flattened: &mut FlattenedRubyArray,
    ) -> Result<(), PostrError> {
        let array_length = ruby_array.len();
        let dimension = i32::try_from(array_length).map_err(|_| {
            PostrError::InvalidInput(
                "LANGUAGE ruby arrays may not exceed PostgreSQL dimension limits".into(),
            )
        })?;

        match flattened.dimensions.get_mut(depth) {
            Some(existing_dimension) if *existing_dimension != dimension => {
                return Err(PostrError::InvalidInput(
                    "LANGUAGE ruby multidimensional arrays must be rectangular".into(),
                ));
            }
            Some(_) => {}
            None => flattened.dimensions.push(dimension),
        }

        let mut entries = Vec::with_capacity(array_length);
        let mut contains_nested_arrays = false;
        let mut contains_scalar_values = false;

        for index in 0..array_length {
            let entry = ruby_array
                .entry::<RubyValue>(index.cast_signed())
                .map_err(|error| PostrError::RubyExecution(error.to_string()))?;
            let nested_array = RArray::from_value(entry);
            contains_nested_arrays |= nested_array.is_some();
            contains_scalar_values |= nested_array.is_none();
            entries.push((entry, nested_array));
        }

        if contains_nested_arrays {
            if contains_scalar_values {
                return Err(PostrError::InvalidInput(
                    "LANGUAGE ruby multidimensional arrays must use nested Ruby arrays consistently".into(),
                ));
            }

            for (entry, nested_array) in entries {
                let nested_array = nested_array.ok_or_else(|| {
                    PostrError::InvalidInput(
                        "LANGUAGE ruby multidimensional arrays cannot contain null sub-arrays"
                            .into(),
                    )
                })?;
                self.flatten_ruby_array_dimension(
                    nested_array,
                    element_type,
                    depth + 1,
                    flattened,
                )?;
                if entry.is_nil() {
                    return Err(PostrError::InvalidInput(
                        "LANGUAGE ruby multidimensional arrays cannot contain null sub-arrays"
                            .into(),
                    ));
                }
            }

            return Ok(());
        }

        for (entry, _) in entries {
            let datum = self.ruby_value_to_option_datum(
                element_type,
                entry,
                "LANGUAGE ruby array return value element",
            )?;
            flattened
                .values
                .push(datum.unwrap_or_else(trigger_null_datum));
            flattened.nulls.push(datum.is_none());
        }

        Ok(())
    }
}

fn datum_to_output_text(datum: pg_sys::Datum, type_oid: pg_sys::Oid) -> Result<String, PostrError> {
    let mut output_function = pg_sys::InvalidOid;
    let mut is_varlena = false;
    // SAFETY: `PostgreSQL` provides output function metadata for valid type OIDs.
    unsafe { pg_sys::getTypeOutputInfo(type_oid, &raw mut output_function, &raw mut is_varlena) };

    // SAFETY: `output_function` is the correct output function for `type_oid`.
    let output = unsafe { pg_sys::OidOutputFunctionCall(output_function, datum) };
    crate::pg_support::pg_allocated_cstr_to_string(output, "type output")
}

fn binary_string_from_bytes(ruby: &magnus::Ruby, bytes: &[u8]) -> RString {
    ruby.str_from_slice(bytes)
}

fn bytea_input_text(bytes: &[u8]) -> String {
    const HEX_DIGITS: &[u8; 16] = b"0123456789abcdef";

    let mut encoded = String::with_capacity(bytes.len() * 2 + 2);
    encoded.push('\\');
    encoded.push('x');
    for byte in bytes {
        encoded.push(char::from(HEX_DIGITS[usize::from(byte >> 4)]));
        encoded.push(char::from(HEX_DIGITS[usize::from(byte & 0x0f)]));
    }
    encoded
}

fn array_type_layout(type_oid: pg_sys::Oid) -> (i32, bool, std::ffi::c_char) {
    let mut type_length = 0_i16;
    let mut type_by_value = false;
    let mut type_alignment = 0;
    // SAFETY: PostgreSQL fills these out-parameters for any valid element type OID.
    unsafe {
        pg_sys::get_typlenbyvalalign(
            type_oid,
            &raw mut type_length,
            &raw mut type_by_value,
            &raw mut type_alignment,
        );
    }

    (i32::from(type_length), type_by_value, type_alignment)
}

#[expect(
    clippy::cast_ptr_alignment,
    reason = "`PostgreSQL` stores `ReturnSetInfo` behind `Node *resultinfo` for active SRF calls"
)]
fn prepare_materialized_set_return(
    fcinfo: pg_sys::FunctionCallInfo,
    return_type: pg_sys::Oid,
) -> Result<MaterializedSetReturn<'static>, PostrError> {
    // SAFETY: PostgreSQL owns `fcinfo` for the active function invocation. For a set-returning
    // function, `resultinfo` points at the live `ReturnSetInfo` for this call context.
    let result_info = unsafe {
        fcinfo
            .as_ref()
            .ok_or_else(|| PostrError::RubyRuntime("call handler received a null fcinfo".into()))?
            .resultinfo
            .cast::<pg_sys::ReturnSetInfo>()
            .as_mut()
            .ok_or_else(|| {
                PostrError::InvalidInput(
                    "set-valued LANGUAGE ruby function called in context that cannot accept a set"
                        .into(),
                )
            })?
    };

    if result_info.allowedModes & pg_sys::SetFunctionReturnMode::SFRM_Materialize.cast_signed() == 0
    {
        return Err(PostrError::InvalidInput(
            "LANGUAGE ruby SETOF functions require materialize mode in this context".into(),
        ));
    }

    // SAFETY: `result_info` validated that PostgreSQL is executing this call as a materialized
    // set-returning function. PostgreSQL initializes the tuplestore and expected tuple descriptor
    // for us.
    unsafe {
        pg_sys::InitMaterializedSRF(fcinfo, pg_sys::MAT_SRF_USE_EXPECTED_DESC);
    }

    let tuple_store = result_info.setResult;
    let set_desc = result_info.setDesc;
    if tuple_store.is_null() || set_desc.is_null() {
        return Err(PostrError::RubyRuntime(
            "LANGUAGE ruby failed to initialize materialized SETOF state".into(),
        ));
    }

    // SAFETY: PostgreSQL populated `setDesc` for the current materialized SRF, and we take a
    // defensive copy so Rust owns the descriptor independently of executor lifetimes.
    let tuple_desc = unsafe { PgTupleDesc::from_pg_copy(set_desc) };
    let return_shape = if return_type == pg_sys::RECORDOID || is_composite_type(return_type) {
        SetReturnShape::Composite
    } else {
        if tuple_desc.len() != 1 {
            return Err(PostrError::RubyRuntime(format!(
                "expected one output column for SETOF {}, found {}",
                format_type_name(return_type)?,
                tuple_desc.len()
            )));
        }

        SetReturnShape::Scalar { return_type }
    };

    Ok(MaterializedSetReturn {
        tuple_store,
        tuple_desc,
        return_shape,
    })
}

fn resolve_call_result_tuple_desc(
    fcinfo: pg_sys::FunctionCallInfo,
) -> Result<PgTupleDesc<'static>, PostrError> {
    let mut resolved_type = pg_sys::InvalidOid;
    let mut tuple_desc = std::ptr::null_mut();
    // SAFETY: `fcinfo` is the active PostgreSQL call frame, and PostgreSQL fills the output
    // pointers with the resolved result shape for this invocation when one exists.
    let type_class = unsafe {
        pg_sys::get_call_result_type(fcinfo, &raw mut resolved_type, &raw mut tuple_desc)
    };

    if tuple_desc.is_null() {
        return Err(PostrError::InvalidInput(
            "LANGUAGE ruby functions returning record require a concrete row shape at the call site; call them in FROM ... AS alias(col type, ...) or cast to a named composite type"
                .into(),
        ));
    }

    match type_class {
        pg_sys::TypeFuncClass::TYPEFUNC_COMPOSITE
        | pg_sys::TypeFuncClass::TYPEFUNC_COMPOSITE_DOMAIN
        | pg_sys::TypeFuncClass::TYPEFUNC_RECORD => {
            // SAFETY: `get_call_result_type` returned a live tuple descriptor for the current
            // invocation, and PostgreSQL expects row-returning call sites to bless it before use.
            let tuple_desc = unsafe {
                pg_sys::BlessTupleDesc(tuple_desc);
                PgTupleDesc::from_pg_copy(tuple_desc)
            };

            Ok(tuple_desc)
        }
        _ => Err(PostrError::InvalidInput(format!(
            "LANGUAGE ruby functions returning record need a row-valued call context, but PostgreSQL resolved {}; call them in FROM ... AS alias(col type, ...) or cast to a named composite type",
            format_type_name(resolved_type).unwrap_or_else(|_| format!("OID {resolved_type}"))
        ))),
    }
}

fn resolve_record_argument_tuple_desc(
    tuple_type: pg_sys::Oid,
    tuple_typmod: i32,
) -> Result<PgTupleDesc<'static>, PostrError> {
    if tuple_type == pg_sys::InvalidOid {
        return Err(PostrError::InvalidInput(
            "LANGUAGE ruby record arguments require a concrete row shape at the call site".into(),
        ));
    }

    // SAFETY: `tuple_type` and `tuple_typmod` came from the live tuple header stored inside the
    // record datum for this function call.
    let tuple_desc = unsafe {
        PgTupleDesc::from_pg_is_copy(pg_sys::lookup_rowtype_tupdesc_copy(
            tuple_type,
            tuple_typmod,
        ))
    };

    Ok(tuple_desc)
}

fn relation_row_type_oid(trigger: &PgTrigger<'_>) -> Result<pg_sys::Oid, PostrError> {
    let trigger_data = trigger.trigger_data();
    // SAFETY: `PgTrigger` guarantees that the trigger relation pointer is valid for the active
    // trigger invocation.
    let relation = unsafe {
        trigger_data
            .tg_relation
            .as_ref()
            .ok_or_else(|| PostrError::RubyRuntime("trigger relation pointer was null".into()))?
    };
    // SAFETY: a live trigger relation always owns a valid `rd_rel` descriptor.
    let relation_form = unsafe {
        relation
            .rd_rel
            .as_ref()
            .ok_or_else(|| PostrError::RubyRuntime("trigger relation descriptor was null".into()))?
    };

    Ok(relation_form.reltype)
}

fn find_tuple_attribute<'a>(
    tuple_desc: &'a PgTupleDesc<'_>,
    column_name: &str,
) -> Option<(usize, &'a pg_sys::FormData_pg_attribute)> {
    tuple_desc
        .iter()
        .enumerate()
        .find(|(_, attribute)| attribute.name() == column_name)
}

fn set_trigger_attribute(
    trigger_attributes: RHash,
    key: &str,
    value: RubyValue,
) -> Result<(), PostrError> {
    trigger_attributes
        .aset(key, value)
        .map_err(|error| PostrError::RubyExecution(error.to_string()))
}

fn coerce_row_hash(value: RubyValue, error_message: &str) -> Result<RHash, PostrError> {
    RHash::try_convert(value).map_err(|_| PostrError::InvalidInput(error_message.into()))
}

fn row_hash_updates(row_hash: RHash) -> Result<Vec<(String, RubyValue)>, PostrError> {
    let mut updates = Vec::new();
    let mut key_error = None;
    row_hash
        .foreach(|key: RubyValue, value: RubyValue| {
            match column_name_from_ruby_key(key) {
                Ok(column_name) => updates.push((column_name, value)),
                Err(error) => {
                    key_error = Some(error);
                    return Ok(ForEach::Stop);
                }
            }

            Ok(ForEach::Continue)
        })
        .map_err(|error| PostrError::RubyExecution(error.to_string()))?;

    if let Some(error) = key_error {
        return Err(error);
    }

    Ok(updates)
}

fn column_name_from_ruby_key(key: RubyValue) -> Result<String, PostrError> {
    if let Some(symbol) = Symbol::from_value(key) {
        return symbol
            .name()
            .map(std::borrow::Cow::into_owned)
            .map_err(|error| PostrError::RubyExecution(error.to_string()));
    }

    if let Some(string) = RString::from_value(key) {
        return string
            .to_string()
            .map_err(|error| PostrError::RubyExecution(error.to_string()));
    }

    String::try_convert(key)
        .map_err(|_| PostrError::InvalidInput("row hashes must be keyed by column name".into()))
}

fn trigger_skip_requested(value: RubyValue) -> Result<bool, PostrError> {
    if bool::try_convert(value).is_ok_and(|boolean| !boolean) {
        return Ok(true);
    }

    if let Some(symbol) = Symbol::from_value(value) {
        return symbol
            .name()
            .map(|name| name.eq_ignore_ascii_case("skip"))
            .map_err(|error| PostrError::RubyExecution(error.to_string()));
    }

    if let Some(string) = RString::from_value(value) {
        return string
            .to_string()
            .map(|text| text.eq_ignore_ascii_case("skip"))
            .map_err(|error| PostrError::RubyExecution(error.to_string()));
    }

    Ok(false)
}

fn trigger_null_datum() -> pg_sys::Datum {
    pg_sys::Datum::from(0)
}

fn pg_trigger_error(error: impl std::error::Error) -> PostrError {
    PostrError::RubyRuntime(error.to_string())
}
