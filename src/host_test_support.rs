//! Shared host-side helpers for PostgreSQL integration tests that need scratch databases.

use std::fs;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use postgres::{Client, Config, Error as PgError, NoTls};

static SCRATCH_DATABASE_COUNTER: AtomicUsize = AtomicUsize::new(0);

pub(super) fn sql_literal(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

pub(super) fn test_asset_dir(name: &str) -> PathBuf {
    let sanitized = name.replace(|character: char| !character.is_ascii_alphanumeric(), "_");
    let path = std::env::temp_dir()
        .join("postr-host-assets")
        .join(sanitized);
    fs::create_dir_all(&path).expect("host test asset directory should be created");
    path
}

pub(super) fn write_file(path: &Path, contents: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("host test asset parent directory should be created");
    }

    fs::write(path, contents).expect("host test asset should be written");
}

pub(super) fn with_scratch_database(prefix: &str, f: impl FnOnce(&mut Client)) {
    let mut maintenance = maintenance_connection();
    let config = database_config(&mut maintenance);
    let database = unique_database_name(prefix);
    drop_database_if_exists(&mut maintenance, &database);

    maintenance
        .batch_execute(&format!("CREATE DATABASE \"{database}\""))
        .expect("host regression should create its scratch database");

    let test_result = catch_unwind(AssertUnwindSafe(|| {
        let mut client = connect_to_database(&config, &database);
        f(&mut client);
    }));

    drop_database_if_exists(&mut maintenance, &database);

    if let Err(payload) = test_result {
        resume_unwind(payload);
    }
}

pub(super) fn query_error_message(client: &mut Client, sql: &str) -> String {
    let error = client
        .query(sql, &[])
        .expect_err("host regression query should fail");
    format_db_error(&error)
}

fn ensure_test_framework_ready() {
    crate::pg_test::setup(vec![]);
    pgrx_tests::run_test(
        "upgrade_regression_bootstrap",
        None,
        crate::pg_test::postgresql_conf_options(),
    )
    .expect("pg_test framework should initialize cleanly");
}

fn unique_database_name(prefix: &str) -> String {
    let suffix = SCRATCH_DATABASE_COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("{prefix}_{:x}_{suffix:x}", std::process::id())
}

fn maintenance_connection() -> Client {
    ensure_test_framework_ready();
    let (client, _session_id) = pgrx_tests::client().expect("pg_test client should connect");
    client
}

fn database_config(client: &mut Client) -> Config {
    let row = client
        .query_one(
            "SELECT current_user, current_setting('port'), current_setting('unix_socket_directories')",
            &[],
        )
        .expect("host regression should query connection settings");

    let user: String = row.get(0);
    let port: String = row.get(1);
    let host = row
        .get::<usize, String>(2)
        .split(',')
        .next()
        .expect("PostgreSQL should expose at least one unix_socket_directories entry")
        .trim()
        .to_owned();
    let port = port
        .parse::<u16>()
        .expect("PostgreSQL port setting should parse as u16");

    let mut config = Config::new();
    config.host(&host);
    config.port(port);
    config.user(&user);
    config
}

fn drop_database_if_exists(client: &mut Client, database: &str) {
    let quoted_database = database.replace('"', "\"\"");
    client
        .query(
            "SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE datname = $1",
            &[&database],
        )
        .expect("host regression should terminate stale sessions");
    client
        .batch_execute(&format!("DROP DATABASE IF EXISTS \"{quoted_database}\""))
        .expect("host regression should drop its scratch database");
}

fn connect_to_database(config: &Config, database: &str) -> Client {
    let mut db_config = config.clone();
    db_config.dbname(database);
    db_config
        .connect(NoTls)
        .expect("host regression should connect to its scratch database")
}

fn format_db_error(error: &PgError) -> String {
    error.as_db_error().map_or_else(
        || error.to_string(),
        |db_error| db_error.message().to_owned(),
    )
}
