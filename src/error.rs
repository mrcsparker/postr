//! Error types and PostgreSQL-facing error bridging.

use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};

use pgrx::pg_sys;
use pgrx::pg_sys::panic::{CaughtError, ErrorReportWithLevel};
use thiserror::Error;

/// Internal error type for the `postr` extension runtime.
#[derive(Debug, Error)]
pub(crate) enum PostrError {
    #[error("{0}")]
    InvalidInput(String),

    #[error("{0}")]
    NotFound(String),

    #[error(transparent)]
    Spi(#[from] pgrx::spi::Error),

    #[error(transparent)]
    Io(#[from] std::io::Error),

    #[error(transparent)]
    Json(#[from] serde_json::Error),

    #[error("{0}")]
    RubyRuntime(String),

    #[error("{0}")]
    RubyExecution(String),
}

/// Convert internal results into `PostgreSQL` `ERROR`s.
pub(crate) fn or_pg_error<T>(result: Result<T, PostrError>) -> T {
    match result {
        Ok(value) => value,
        Err(error) => pgrx::error!("{error}"),
    }
}

pub(crate) fn catch_postgres_error<T>(
    f: impl FnOnce() -> T,
    map_error: impl FnOnce(String) -> PostrError,
) -> Result<T, PostrError> {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(value) => Ok(value),
        Err(payload) => match payload.downcast::<CaughtError>() {
            Ok(caught) => {
                let message = format_caught_error(caught.as_ref());
                // SAFETY: after catching and handling a PostgreSQL error, the backend must leave
                // the error subsystem before resuming normal execution.
                unsafe { pg_sys::FlushErrorState() };

                if matches!(caught.as_ref(), CaughtError::RustPanic { .. }) {
                    resume_unwind(caught);
                }

                Err(map_error(message))
            }
            Err(payload) => resume_unwind(payload),
        },
    }
}

pub(crate) fn format_caught_error(caught: &CaughtError) -> String {
    match caught {
        CaughtError::PostgresError(report) | CaughtError::ErrorReport(report) => {
            format_error_report(report)
        }
        CaughtError::RustPanic { ereport, .. } => format_error_report(ereport),
    }
}

fn format_error_report(report: &ErrorReportWithLevel) -> String {
    let mut message = report.message().to_owned();

    if let Some(detail) = report.detail() {
        message.push_str("\nDETAIL: ");
        message.push_str(detail);
    }

    if let Some(hint) = report.hint() {
        message.push_str("\nHINT: ");
        message.push_str(hint);
    }

    message
}
