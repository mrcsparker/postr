//! Small helpers for `PostgreSQL` FFI and datum conversion.

use std::ffi::{CStr, CString};

use pgrx::datum::FromDatum;
use pgrx::pg_catalog::pg_proc::PgProc;
use pgrx::pg_sys::AsPgCStr;
use pgrx::prelude::*;
use pgrx::{IntoDatum, direct_function_call};

use crate::error::{PostrError, catch_postgres_error};

/// Read an argument datum from a `FunctionCallInfo`.
pub(crate) fn function_arg_datum(
    fcinfo: pg_sys::FunctionCallInfo,
    index: usize,
) -> Option<pg_sys::Datum> {
    // SAFETY: `fcinfo` comes from `PostgreSQL` and `index` is bounded by the caller's
    // validated function signature.
    unsafe { pgrx::pg_getarg_datum(fcinfo, index) }
}

/// Convert a Rust string into a `PostgreSQL` datum using the target type's input function.
pub(crate) fn scalar_text_to_datum(
    text: &str,
    input_type_oid: pg_sys::Oid,
    display_type_oid: pg_sys::Oid,
    value_context: &str,
) -> Result<pg_sys::Datum, PostrError> {
    let mut input_function = pg_sys::InvalidOid;
    let mut typ_io_param = pg_sys::InvalidOid;
    // SAFETY: `PostgreSQL` provides the type OID and fills output parameters.
    unsafe {
        pg_sys::getTypeInputInfo(
            input_type_oid,
            &raw mut input_function,
            &raw mut typ_io_param,
        );
    };

    let c_string = text.as_pg_cstr();
    let datum = catch_postgres_error(
        // SAFETY: the input function and parameter OID were resolved for `input_type_oid`, and
        // the C string remains valid for the duration of the call.
        || unsafe { pg_sys::OidInputFunctionCall(input_function, c_string, typ_io_param, -1) },
        |message| {
            PostrError::InvalidInput(format!(
                "{value_context} is invalid for {}: {message}",
                format_type_name(display_type_oid)
                    .unwrap_or_else(|_| format!("OID {display_type_oid}"))
            ))
        },
    );
    // SAFETY: `as_pg_cstr()` allocated this string with `PostgreSQL` memory management.
    unsafe { pg_sys::pfree(c_string.cast()) };
    datum
}

/// Apply `PostgreSQL` domain constraints to a value built by the Ruby runtime.
pub(crate) fn apply_domain_constraints(
    datum: Option<pg_sys::Datum>,
    domain_type_oid: pg_sys::Oid,
    value_context: &str,
) -> Result<Option<pg_sys::Datum>, PostrError> {
    if base_type_oid(domain_type_oid) == domain_type_oid {
        return Ok(datum);
    }

    let domain_name =
        format_type_name(domain_type_oid).unwrap_or_else(|_| format!("OID {domain_type_oid}"));
    let mut extra = std::ptr::null_mut();
    catch_postgres_error(
        // SAFETY: `domain_type_oid` is the live declared SQL type for this value, and the
        // current PostgreSQL memory context is valid for transient domain-check state.
        || unsafe {
            pg_sys::domain_check(
                datum.unwrap_or_else(|| pg_sys::Datum::from(0_usize)),
                datum.is_none(),
                domain_type_oid,
                &raw mut extra,
                pg_sys::CurrentMemoryContext,
            );
        },
        |message| {
            PostrError::InvalidInput(format!(
                "{value_context} violated domain {domain_name}: {message}"
            ))
        },
    )?;

    Ok(datum)
}

/// Resolve a function catalog row by OID.
pub(crate) fn pg_proc(function_oid: pg_sys::Oid) -> Result<PgProc, PostrError> {
    PgProc::new(function_oid).ok_or_else(|| {
        PostrError::NotFound(format!(
            "cache lookup failed for function OID {function_oid}"
        ))
    })
}

/// Convert a `PostgreSQL`-allocated C string into an owned Rust string.
pub(crate) fn pg_allocated_cstr_to_string(
    ptr: *mut std::ffi::c_char,
    label: &str,
) -> Result<String, PostrError> {
    if ptr.is_null() {
        return Err(PostrError::NotFound(format!("could not resolve {label}")));
    }

    // SAFETY: `PostgreSQL` returned a valid, NUL-terminated C string pointer.
    let text = unsafe { CStr::from_ptr(ptr) }
        .to_string_lossy()
        .into_owned();
    // SAFETY: `PostgreSQL` allocated the string and expects `pfree`.
    unsafe { pg_sys::pfree(ptr.cast()) };
    Ok(text)
}

/// Format a `PostgreSQL` type name for human-readable error messages.
pub(crate) fn format_type_name(type_oid: pg_sys::Oid) -> Result<String, PostrError> {
    // SAFETY: `PostgreSQL` owns the returned C string and `pg_allocated_cstr_to_string`
    // handles freeing it.
    pg_allocated_cstr_to_string(unsafe { pg_sys::format_type_be(type_oid) }, "type name")
}

/// Resolve a domain type to its base type when one exists.
pub(crate) fn base_type_oid(type_oid: pg_sys::Oid) -> pg_sys::Oid {
    // SAFETY: `getBaseType` is pure for a valid type OID.
    let base_type = unsafe { pg_sys::getBaseType(type_oid) };
    if base_type == pg_sys::InvalidOid {
        type_oid
    } else {
        base_type
    }
}

/// Return the element type for an array or domain-over-array OID.
pub(crate) fn array_element_type_oid(type_oid: pg_sys::Oid) -> Option<pg_sys::Oid> {
    let base_type = base_type_oid(type_oid);
    // SAFETY: `get_element_type` is pure for a valid type OID.
    let element_type = unsafe { pg_sys::get_element_type(base_type) };
    (element_type != pg_sys::InvalidOid).then_some(element_type)
}

/// Return whether the type is a `PostgreSQL` array or domain-over-array.
pub(crate) fn is_array_type(type_oid: pg_sys::Oid) -> bool {
    array_element_type_oid(type_oid).is_some()
}

/// Return whether the type is a `PostgreSQL` composite row type.
pub(crate) fn is_composite_type(type_oid: pg_sys::Oid) -> bool {
    typtype_matches(base_type_oid(type_oid), pg_sys::TYPTYPE_COMPOSITE)
}

/// Return whether the type is a `PostgreSQL` enum or domain-over-enum.
pub(crate) fn is_enum_type(type_oid: pg_sys::Oid) -> bool {
    typtype_matches(base_type_oid(type_oid), pg_sys::TYPTYPE_ENUM)
}

/// Return whether the type is a `PostgreSQL` range or domain-over-range.
pub(crate) fn is_range_type(type_oid: pg_sys::Oid) -> bool {
    typtype_matches(base_type_oid(type_oid), pg_sys::TYPTYPE_RANGE)
}

/// Return the subtype for a range or domain-over-range OID.
pub(crate) fn range_subtype_oid(type_oid: pg_sys::Oid) -> Option<pg_sys::Oid> {
    let base_type = base_type_oid(type_oid);
    if !is_range_type(base_type) {
        return None;
    }

    // SAFETY: `get_range_subtype` is pure for a valid range type OID.
    let subtype = unsafe { pg_sys::get_range_subtype(base_type) };
    (subtype != pg_sys::InvalidOid).then_some(subtype)
}

/// Resolve a `PostgreSQL` type name into an OID.
#[cfg_attr(
    test,
    expect(
        dead_code,
        reason = "backend-only Postr prelude is excluded from lib tests"
    )
)]
pub(crate) fn resolve_type_name_oid(
    type_name: &str,
    value_context: &str,
) -> Result<pg_sys::Oid, PostrError> {
    if type_name.is_empty() {
        return Err(PostrError::InvalidInput(format!(
            "{value_context} must name a PostgreSQL type"
        )));
    }

    let type_name_cstring = CString::new(type_name).map_err(|_| {
        PostrError::InvalidInput(format!("{value_context} may not contain NUL bytes"))
    })?;
    catch_postgres_error(
        // SAFETY: `type_name_cstring` is a valid, NUL-terminated string for the duration of the
        // direct function call.
        || unsafe {
            direct_function_call::<pg_sys::Oid>(
                pg_sys::regtypein,
                &[type_name_cstring.as_c_str().into_datum()],
            )
        },
        |message| {
            PostrError::InvalidInput(format!(
                "{value_context} references unknown PostgreSQL type {type_name:?}: {message}"
            ))
        },
    )?
    .ok_or_else(|| {
        PostrError::NotFound(format!(
            "{value_context} resolved PostgreSQL type {type_name:?} to NULL"
        ))
    })
}

/// Return the array type OID for a scalar, domain, or composite element type.
#[cfg_attr(
    test,
    expect(
        dead_code,
        reason = "backend-only Postr prelude is excluded from lib tests"
    )
)]
pub(crate) fn array_type_oid(element_type_oid: pg_sys::Oid) -> Option<pg_sys::Oid> {
    // SAFETY: `get_array_type` is pure for a valid element type OID.
    let array_type = unsafe { pg_sys::get_array_type(base_type_oid(element_type_oid)) };
    (array_type != pg_sys::InvalidOid).then_some(array_type)
}

/// Return whether the type is a `PostgreSQL` pseudotype.
pub(crate) fn is_pseudo_type(type_oid: pg_sys::Oid) -> bool {
    typtype_matches(type_oid, pg_sys::TYPTYPE_PSEUDO)
}

fn typtype_matches(type_oid: pg_sys::Oid, expected: u8) -> bool {
    // PostgreSQL encodes type classes as ASCII tag bytes, so normalizing both sides to `u8`
    // keeps the comparison portable across platforms where `c_char` is signed or unsigned.
    // SAFETY: `get_typtype` is pure for a valid type OID.
    unsafe { pg_sys::get_typtype(type_oid).to_ne_bytes()[0] == expected }
}

/// Decode a `PostgreSQL` datum into a Rust type via `FromDatum`.
pub(crate) fn decode_datum<T: FromDatum>(
    datum: pg_sys::Datum,
    type_oid: pg_sys::Oid,
) -> Result<T, PostrError> {
    // SAFETY: the caller provides the datum and its corresponding `PostgreSQL` type OID.
    unsafe { T::from_polymorphic_datum(datum, false, base_type_oid(type_oid)) }.ok_or_else(|| {
        PostrError::RubyRuntime(format!(
            "failed to decode `PostgreSQL` value of type {}",
            format_type_name(type_oid).unwrap_or_else(|_| format!("OID {type_oid}"))
        ))
    })
}

pub(crate) const fn is_polymorphic_type(type_oid: pg_sys::Oid) -> bool {
    matches!(
        type_oid,
        pg_sys::ANYELEMENTOID
            | pg_sys::ANYARRAYOID
            | pg_sys::ANYNONARRAYOID
            | pg_sys::ANYENUMOID
            | pg_sys::ANYRANGEOID
            | pg_sys::ANYMULTIRANGEOID
            | pg_sys::ANYCOMPATIBLEOID
            | pg_sys::ANYCOMPATIBLEARRAYOID
            | pg_sys::ANYCOMPATIBLENONARRAYOID
            | pg_sys::ANYCOMPATIBLERANGEOID
            | pg_sys::ANYCOMPATIBLEMULTIRANGEOID
    )
}
