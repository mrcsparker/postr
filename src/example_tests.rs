//! Host-side regression tests that execute the user-facing SQL cookbook in `examples/`.

use std::fs;
use std::path::PathBuf;

use crate::host_test_support::{sql_literal, test_asset_dir, with_scratch_database, write_file};

fn example_sql_path(file_name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("examples")
        .join(file_name)
}

fn load_example_sql(file_name: &str) -> String {
    fs::read_to_string(example_sql_path(file_name))
        .expect("example regression should read the cookbook SQL file")
}

fn execute_example(prefix: &str, file_name: &str) {
    execute_transformed_example(prefix, file_name, std::convert::identity);
}

fn execute_transformed_example(
    prefix: &str,
    file_name: &str,
    transform: impl FnOnce(String) -> String,
) {
    with_scratch_database(prefix, |client| {
        let sql = transform(load_example_sql(file_name));
        client
            .batch_execute(&sql)
            .expect("example regression should execute the cookbook SQL file");
    });
}

#[test]
fn hello_example_should_execute_cleanly() {
    execute_example("postr_example_hello", "01-hello.sql");
}

#[test]
fn postr_queries_example_should_execute_cleanly() {
    execute_example("postr_example_queries", "02-postr-queries.sql");
}

#[test]
fn explicit_types_example_should_execute_cleanly() {
    execute_example("postr_example_explicit_types", "03-explicit-types.sql");
}

#[test]
fn transactions_example_should_execute_cleanly() {
    execute_example("postr_example_transactions", "04-transactions.sql");
}

#[test]
fn setof_example_should_execute_cleanly() {
    execute_example("postr_example_setof", "05-setof.sql");
}

#[test]
fn triggers_example_should_execute_cleanly() {
    execute_example("postr_example_triggers", "06-triggers.sql");
}

#[test]
fn curated_requires_example_should_execute_cleanly() {
    let helper_dir = test_asset_dir("example_curated_requires");
    write_file(
        &helper_dir.join("postr_helpers.rb"),
        r#"
module PostrHelpers
  def self.greet(name)
    "hello from helper to #{name}"
  end
end
"#,
    );

    execute_transformed_example(
        "postr_example_curated_requires",
        "07-curated-requires.sql",
        |sql| {
            let rewritten_sql = sql.replace(
                &sql_literal("/opt/postr/ruby"),
                &sql_literal(helper_dir.to_string_lossy().as_ref()),
            );
            assert_ne!(rewritten_sql, sql);
            rewritten_sql
        },
    );
}

#[test]
fn rules_engine_example_should_execute_cleanly() {
    execute_example("postr_example_rules_engine", "08-rules-engine.sql");
}

#[test]
fn ruby_first_example_should_execute_cleanly() {
    execute_example("postr_example_ruby_first", "09-ruby-first.sql");
}

#[test]
fn order_decision_engine_example_should_execute_cleanly() {
    execute_example("postr_example_order_decision_engine", "11-order-decision-engine.sql");
}
