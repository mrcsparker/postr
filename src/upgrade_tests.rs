//! Host-side regression tests for extension lifecycle and GUC policy behavior.

use crate::host_test_support::{
    query_error_message, sql_literal, test_asset_dir, with_scratch_database, write_file,
};

#[test]
fn extension_can_upgrade_from_0_0_1() {
    with_scratch_database("postr_upgrade", |client| {
        client
            .batch_execute("CREATE EXTENSION postr VERSION '0.0.1'")
            .expect("upgrade regression should install the historical version");

        let original_version: String = client
            .query_one(
                "SELECT extversion FROM pg_extension WHERE extname = 'postr'",
                &[],
            )
            .expect("upgrade regression should inspect the installed version")
            .get(0);
        assert_eq!(original_version, "0.0.1");

        client
            .batch_execute("ALTER EXTENSION postr UPDATE TO '0.1.0'")
            .expect("upgrade regression should update the extension");

        let upgraded_version: String = client
            .query_one(
                "SELECT extversion FROM pg_extension WHERE extname = 'postr'",
                &[],
            )
            .expect("upgrade regression should inspect the upgraded version")
            .get(0);
        assert_eq!(upgraded_version, "0.1.0");

        let hello: String = client
            .query_one("SELECT hello_postr()", &[])
            .expect("upgrade regression should see SQL objects added by the upgrade")
            .get(0);
        assert_eq!(hello, "Hello from postr");

        client
            .batch_execute(
                r#"
                CREATE FUNCTION public.ruby_upgrade_smoke(name text)
                RETURNS text
                LANGUAGE ruby
                AS $ruby$
                  def call(name:)
                    "hello, #{name}"
                  end
                $ruby$;
                "#,
            )
            .expect("upgrade regression should create native ruby functions after upgrade");

        let greeting: String = client
            .query_one("SELECT public.ruby_upgrade_smoke('postgres')", &[])
            .expect("upgrade regression should execute native ruby functions after upgrade")
            .get(0);
        assert_eq!(greeting, "hello, postgres");
    });
}

#[test]
fn guc_local_require_settings_reset_after_commit() {
    with_scratch_database("postr_guc_scope", |client| {
        let helper_dir = test_asset_dir("guc_local_require_scope");
        write_file(
            &helper_dir.join("postr_scope_helper.rb"),
            r#"
module PostrScopeHelper
  def self.message
    "scoped helper"
  end
end
"#,
        );

        client
            .batch_execute("CREATE EXTENSION postr")
            .expect("scope regression should install postr");
        client
            .batch_execute(
                r#"
                CREATE FUNCTION public.ruby_scope_probe()
                RETURNS text
                LANGUAGE ruby
                AS $ruby$
                  def call
                    require "postr_scope_helper"
                    PostrScopeHelper.message
                  end
                $ruby$;
                "#,
            )
            .expect("scope regression should create the probe function");

        client
            .batch_execute("BEGIN")
            .expect("scope regression should open a transaction");
        client
            .batch_execute(&format!(
                "SET LOCAL postr.extra_load_paths = {};
                 SET LOCAL postr.allowed_requires = 'postr_scope_helper';",
                sql_literal(helper_dir.to_string_lossy().as_ref())
            ))
            .expect("scope regression should set scoped policy");

        let scoped_result: String = client
            .query_one("SELECT public.ruby_scope_probe()", &[])
            .expect("scope regression should succeed while SET LOCAL is active")
            .get(0);
        assert_eq!(scoped_result, "scoped helper");

        client
            .batch_execute("COMMIT")
            .expect("scope regression should commit its transaction");

        let error = query_error_message(client, "SELECT public.ruby_scope_probe()");
        assert!(error.contains("postr blocked require \"postr_scope_helper\""));
    });
}

#[test]
fn guc_reset_removes_vendored_gem_access() {
    with_scratch_database("postr_guc_reset", |client| {
        let gem_home = test_asset_dir("guc_reset_gem_home");
        let gem_root = gem_home.join("gems").join("postr_reset_echo-0.1.0");
        write_file(
            &gem_home
                .join("specifications")
                .join("postr_reset_echo-0.1.0.gemspec"),
            r#"
Gem::Specification.new do |spec|
  spec.name = "postr_reset_echo"
  spec.version = "0.1.0"
  spec.summary = "postr reset test gem"
  spec.author = "postr"
  spec.files = ["lib/postr_reset_echo.rb"]
  spec.require_paths = ["lib"]
end
"#,
        );
        write_file(
            &gem_root.join("lib").join("postr_reset_echo.rb"),
            r#"
module PostrResetEcho
  def self.call(name)
    "reset gem says hi to #{name}"
  end
end
"#,
        );

        client
            .batch_execute("CREATE EXTENSION postr")
            .expect("reset regression should install postr");
        client
            .batch_execute(
                r#"
                CREATE FUNCTION public.ruby_reset_gem_probe(name text)
                RETURNS text
                LANGUAGE ruby
                AS $ruby$
                  def call(name:)
                    require "postr_reset_echo"
                    PostrResetEcho.call(name)
                  end
                $ruby$;
                "#,
            )
            .expect("reset regression should create the probe function");

        client
            .batch_execute(&format!(
                "SET postr.gem_home = {};
                 SET postr.allowed_gems = 'postr_reset_echo';
                 SET postr.allowed_requires = 'postr_reset_echo';",
                sql_literal(gem_home.to_string_lossy().as_ref())
            ))
            .expect("reset regression should enable vendored gem access");

        let allowed_result: String = client
            .query_one("SELECT public.ruby_reset_gem_probe('Ada')", &[])
            .expect("reset regression should succeed before reset")
            .get(0);
        assert_eq!(allowed_result, "reset gem says hi to Ada");

        client
            .batch_execute(
                "RESET postr.gem_home;
                 RESET postr.allowed_gems;",
            )
            .expect("reset regression should clear the vendored gem policy");

        let error = query_error_message(client, "SELECT public.ruby_reset_gem_probe('Ada')");
        assert!(error.contains("cannot load such file -- postr_reset_echo"));

        client
            .batch_execute("RESET postr.allowed_requires")
            .expect("reset regression should clear the remaining require policy");
    });
}
