//! `PostgreSQL` extension entrypoints for the embedded Ruby runtime.

#![cfg_attr(
    not(test),
    deny(clippy::expect_used, clippy::panic, clippy::unwrap_used)
)]

#[doc(hidden)]
pub mod config;
#[doc(hidden)]
pub mod error;
#[doc(hidden)]
pub mod language;
#[doc(hidden)]
pub mod pg_support;
#[cfg(not(test))]
#[doc(hidden)]
pub mod postr_prelude;
#[doc(hidden)]
pub mod runtime;
#[doc(hidden)]
pub mod type_mapping;

#[cfg(all(test, feature = "pg_test"))]
mod example_tests;
#[cfg(all(test, feature = "pg_test"))]
mod host_test_support;
#[cfg(feature = "pg_test")]
mod sql_tests;
#[cfg(all(test, feature = "pg_test"))]
mod upgrade_tests;

use pgrx::pg_sys;
use pgrx::{pg_extern, pg_guard};

use crate::error::or_pg_error;
use crate::language::RubyLanguageHandler;

pgrx::pg_module_magic!();

/// Basic extension health check.
#[pg_extern]
const fn hello_postr() -> &'static str {
    "Hello from postr"
}

#[unsafe(no_mangle)]
#[doc(hidden)]
/// `PostgreSQL` metadata entry for the Ruby call handler symbol.
pub const extern "C" fn pg_finfo_ruby_call_handler() -> &'static pg_sys::Pg_finfo_record {
    const V1_API: pg_sys::Pg_finfo_record = pg_sys::Pg_finfo_record { api_version: 1 };
    &V1_API
}

#[unsafe(no_mangle)]
#[doc(hidden)]
/// `PostgreSQL` metadata entry for the Ruby validator symbol.
pub const extern "C" fn pg_finfo_ruby_validator() -> &'static pg_sys::Pg_finfo_record {
    const V1_API: pg_sys::Pg_finfo_record = pg_sys::Pg_finfo_record { api_version: 1 };
    &V1_API
}

#[unsafe(no_mangle)]
#[doc(hidden)]
/// `PostgreSQL` metadata entry for the Ruby inline-handler symbol.
pub const extern "C" fn pg_finfo_ruby_inline_handler() -> &'static pg_sys::Pg_finfo_record {
    const V1_API: pg_sys::Pg_finfo_record = pg_sys::Pg_finfo_record { api_version: 1 };
    &V1_API
}

/// Register extension-wide settings during module load.
#[pg_guard]
pub extern "C-unwind" fn _PG_init() {
    config::init_gucs();
}

/// `PostgreSQL` call handler for native `LANGUAGE ruby` functions.
///
/// # Safety
/// `PostgreSQL` invokes this entry point with a valid `FunctionCallInfo` for the active function
/// call frame.
#[pg_guard]
#[unsafe(no_mangle)]
pub unsafe extern "C-unwind" fn ruby_call_handler(
    fcinfo: pg_sys::FunctionCallInfo,
) -> pg_sys::Datum {
    or_pg_error(RubyLanguageHandler::call(fcinfo))
}

/// `PostgreSQL` inline handler for `DO LANGUAGE ruby`.
///
/// # Safety
/// `PostgreSQL` invokes this entry point with a valid `FunctionCallInfo` whose first argument is
/// an `InlineCodeBlock`.
#[pg_guard]
#[unsafe(no_mangle)]
pub unsafe extern "C-unwind" fn ruby_inline_handler(
    fcinfo: pg_sys::FunctionCallInfo,
) -> pg_sys::Datum {
    or_pg_error(RubyLanguageHandler::inline(fcinfo));
    pgrx::pg_return_void()
}

/// `PostgreSQL` validator for native `LANGUAGE ruby` functions.
///
/// # Safety
/// `PostgreSQL` invokes this entry point with a valid `FunctionCallInfo` for validator execution.
#[pg_guard]
#[unsafe(no_mangle)]
pub unsafe extern "C-unwind" fn ruby_validator(fcinfo: pg_sys::FunctionCallInfo) -> pg_sys::Datum {
    or_pg_error(RubyLanguageHandler::validate(fcinfo));
    pgrx::pg_return_void()
}

pgrx::extension_sql!(
    r"
CREATE SCHEMA IF NOT EXISTS postr;

CREATE FUNCTION postr.ruby_call_handler()
RETURNS language_handler
AS 'MODULE_PATHNAME', 'ruby_call_handler'
LANGUAGE C;

CREATE FUNCTION postr.ruby_validator(oid)
RETURNS void
AS 'MODULE_PATHNAME', 'ruby_validator'
LANGUAGE C;

CREATE FUNCTION postr.ruby_inline_handler(internal)
RETURNS void
AS 'MODULE_PATHNAME', 'ruby_inline_handler'
LANGUAGE C;

DO $postr$
BEGIN
    IF EXISTS (
        SELECT 1
        FROM pg_language
        WHERE lanname = 'ruby'
    ) THEN
        IF EXISTS (
            SELECT 1
            FROM pg_language
            WHERE lanname = 'ruby'
              AND lanplcallfoid = 'postr.ruby_call_handler()'::regprocedure
              AND laninline = 'postr.ruby_inline_handler(internal)'::regprocedure
              AND lanvalidator = 'postr.ruby_validator(oid)'::regprocedure
        ) THEN
            RETURN;
        END IF;

        RAISE EXCEPTION 'language ruby already exists and is not managed by postr';
    END IF;

    CREATE LANGUAGE ruby
        HANDLER postr.ruby_call_handler
        INLINE postr.ruby_inline_handler
        VALIDATOR postr.ruby_validator;
END
$postr$;
",
    name = "postr_ruby_language",
);

/// `pgrx` test hooks used when running backend integration tests.
#[cfg(feature = "pg_test")]
pub mod pg_test {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::OnceLock;

    static UPGRADE_FIXTURES_INSTALLED: OnceLock<()> = OnceLock::new();

    /// Configure extension-specific test setup.
    pub fn setup(_options: Vec<&str>) {
        UPGRADE_FIXTURES_INSTALLED.get_or_init(install_upgrade_fixtures);
    }

    /// Return additional `postgresql.conf` settings for the test cluster.
    pub fn postgresql_conf_options() -> Vec<&'static str> {
        vec![]
    }

    fn install_upgrade_fixtures() {
        let source = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("testdata")
            .join("upgrade")
            .join("postr--0.0.1.sql");
        let destination = extension_dir().join("postr--0.0.1.sql");
        fs::copy(&source, &destination).unwrap_or_else(|error| {
            panic!(
                "failed to install upgrade fixture {} -> {}: {error}",
                source.display(),
                destination.display()
            )
        });
    }

    fn extension_dir() -> PathBuf {
        let pgrx = pgrx_pg_config::Pgrx::from_config()
            .expect("pg_test should be able to load the pgrx configuration");
        let major_version = pgrx::pg_sys::get_pg_major_version_string();
        let label = format!("pg{major_version}");
        let pg_config = pgrx
            .get(&label)
            .expect("pg_test should resolve the active pg_config")
            .clone();

        pg_config
            .extension_dir()
            .expect("pg_test should resolve the extension installation directory")
    }
}
