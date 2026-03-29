//! `PostgreSQL` settings that shape the embedded Ruby runtime policy.

use std::ffi::{CStr, CString};
use std::path::Path;

use pgrx::guc::{GucContext, GucFlags, GucRegistry, GucSetting};

use crate::error::PostrError;

static EXTRA_LOAD_PATHS: GucSetting<Option<CString>> =
    GucSetting::<Option<CString>>::new(None::<&'static CStr>);
static ALLOWED_REQUIRES: GucSetting<Option<CString>> =
    GucSetting::<Option<CString>>::new(None::<&'static CStr>);
static GEM_HOME: GucSetting<Option<CString>> =
    GucSetting::<Option<CString>>::new(None::<&'static CStr>);
static ALLOWED_GEMS: GucSetting<Option<CString>> =
    GucSetting::<Option<CString>>::new(None::<&'static CStr>);

/// Canonicalized Ruby runtime policy derived from `PostgreSQL` settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RubySecurityConfig {
    /// Additional absolute directories that Ruby `require` may search.
    pub(crate) extra_load_paths: Vec<String>,
    /// Top-level logical feature names that Ruby code may `require`.
    pub(crate) allowed_requires: Vec<String>,
    /// Optional vendored gem home scanned for explicitly allowed gems.
    pub(crate) gem_home: Option<String>,
    /// Gem names allowed to contribute `lib/` entries from `gem_home`.
    pub(crate) allowed_gems: Vec<String>,
}

impl RubySecurityConfig {
    /// Build and validate the current configuration from `PostgreSQL` settings.
    pub(crate) fn from_gucs() -> Result<Self, PostrError> {
        Ok(Self {
            extra_load_paths: parse_csv(EXTRA_LOAD_PATHS.get(), "postr.extra_load_paths")?
                .into_iter()
                .map(|path| normalize_absolute_directory(path.as_str(), "postr.extra_load_paths"))
                .collect::<Result<Vec<_>, _>>()?,
            allowed_requires: parse_csv(ALLOWED_REQUIRES.get(), "postr.allowed_requires")?
                .into_iter()
                .map(|feature| normalize_require_name(feature.as_str(), "postr.allowed_requires"))
                .collect::<Result<Vec<_>, _>>()?,
            gem_home: GEM_HOME
                .get()
                .map(|value| value.to_string_lossy().into_owned())
                .map(|path| normalize_absolute_directory(path.as_str(), "postr.gem_home"))
                .transpose()?,
            allowed_gems: parse_csv(ALLOWED_GEMS.get(), "postr.allowed_gems")?
                .into_iter()
                .map(|gem_name| normalize_gem_name(gem_name.as_str(), "postr.allowed_gems"))
                .collect::<Result<Vec<_>, _>>()?,
        })
    }
}

/// Register `postr` `PostgreSQL` settings during extension load.
pub(crate) fn init_gucs() {
    GucRegistry::define_string_guc(
        c"postr.extra_load_paths",
        c"Additional absolute Ruby load-path directories.",
        c"Comma-separated absolute directories appended to postr's curated Ruby require path.",
        &EXTRA_LOAD_PATHS,
        GucContext::Suset,
        GucFlags::SUPERUSER_ONLY | GucFlags::NOT_WHILE_SEC_REST,
    );
    GucRegistry::define_string_guc(
        c"postr.allowed_requires",
        c"Top-level Ruby features that postr may require.",
        c"Comma-separated logical feature names allowed for top-level require calls in LANGUAGE ruby code.",
        &ALLOWED_REQUIRES,
        GucContext::Suset,
        GucFlags::SUPERUSER_ONLY | GucFlags::NOT_WHILE_SEC_REST,
    );
    GucRegistry::define_string_guc(
        c"postr.gem_home",
        c"Vendored gem home for postr.",
        c"Absolute gem home scanned for explicitly allowed gems before Ruby code runs.",
        &GEM_HOME,
        GucContext::Suset,
        GucFlags::SUPERUSER_ONLY | GucFlags::NOT_WHILE_SEC_REST,
    );
    GucRegistry::define_string_guc(
        c"postr.allowed_gems",
        c"Vendored gem names that postr may expose.",
        c"Comma-separated gem names whose require paths should be exposed from postr.gem_home.",
        &ALLOWED_GEMS,
        GucContext::Suset,
        GucFlags::SUPERUSER_ONLY | GucFlags::NOT_WHILE_SEC_REST,
    );
}

fn parse_csv(value: Option<CString>, setting_name: &str) -> Result<Vec<String>, PostrError> {
    let Some(value) = value else {
        return Ok(Vec::new());
    };

    let mut values = Vec::new();
    for entry in value.to_string_lossy().split(',') {
        let trimmed = entry.trim();
        if trimmed.is_empty() {
            continue;
        }

        if values.iter().any(|existing| existing == trimmed) {
            continue;
        }

        if trimmed.as_bytes().contains(&b'\0') {
            return Err(PostrError::InvalidInput(format!(
                "{setting_name} may not contain NUL bytes"
            )));
        }

        values.push(trimmed.to_owned());
    }

    Ok(values)
}

fn normalize_absolute_directory(raw: &str, setting_name: &str) -> Result<String, PostrError> {
    let path = Path::new(raw);
    if !path.is_absolute() {
        return Err(PostrError::InvalidInput(format!(
            "{setting_name} entries must be absolute directories: {raw:?}"
        )));
    }

    let canonical = path.canonicalize()?;
    if !canonical.is_dir() {
        return Err(PostrError::InvalidInput(format!(
            "{setting_name} entries must be directories: {raw:?}"
        )));
    }

    Ok(canonical.to_string_lossy().into_owned())
}

fn normalize_require_name(raw: &str, setting_name: &str) -> Result<String, PostrError> {
    if raw.starts_with('/') || has_disallowed_extension(raw) {
        return Err(PostrError::InvalidInput(format!(
            "{setting_name} entries must be logical require names without extensions: {raw:?}"
        )));
    }

    validate_path_like_name(raw, setting_name)
}

fn normalize_gem_name(raw: &str, setting_name: &str) -> Result<String, PostrError> {
    if raw.is_empty()
        || raw.starts_with('-')
        || raw.contains('/')
        || !raw
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || matches!(character, '_' | '-'))
    {
        return Err(PostrError::InvalidInput(format!(
            "{setting_name} entries must be bare gem names: {raw:?}"
        )));
    }

    Ok(raw.to_owned())
}

fn validate_path_like_name(raw: &str, setting_name: &str) -> Result<String, PostrError> {
    if raw.is_empty()
        || raw.contains("//")
        || raw
            .split('/')
            .any(|segment| segment.is_empty() || matches!(segment, "." | ".."))
        || !raw.chars().all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '_' | '-' | '/')
        })
    {
        return Err(PostrError::InvalidInput(format!(
            "{setting_name} entries must use logical names without traversal: {raw:?}"
        )));
    }

    Ok(raw.to_owned())
}

fn has_disallowed_extension(raw: &str) -> bool {
    Path::new(raw)
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            extension.eq_ignore_ascii_case("rb") || extension.eq_ignore_ascii_case("so")
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn require_names_reject_extensions_and_traversal() {
        for invalid in ["../json", "json.rb", "/tmp/x", "json//ext"] {
            assert!(normalize_require_name(invalid, "postr.allowed_requires").is_err());
        }
    }

    #[test]
    fn gem_names_reject_paths() {
        for invalid in ["json/ext", "../rack", ".hidden", "rack.rb"] {
            assert!(normalize_gem_name(invalid, "postr.allowed_gems").is_err());
        }
    }

    #[test]
    fn parse_csv_deduplicates_trimmed_entries() {
        let value = CString::new(" json ,time,json ").expect("csv should build");

        assert_eq!(
            parse_csv(Some(value), "postr.allowed_requires").expect("csv should parse"),
            vec![String::from("json"), String::from("time")]
        );
    }

    #[test]
    fn absolute_directories_reject_relative_paths() {
        assert!(normalize_absolute_directory("tmp/lib", "postr.extra_load_paths").is_err());
    }
}
