//! `cargo-pgrx` embed entrypoint for this extension crate.

#![allow(
    missing_docs,
    reason = "`pgrx::pgrx_embed!` expands to generated glue without rustdoc."
)]

::pgrx::pgrx_embed!();
