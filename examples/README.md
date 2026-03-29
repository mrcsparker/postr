# Examples

These examples are the user-facing cookbook for `postr`.

Most entries are PostgreSQL-first `.sql` files so you can run them directly with `psql`:

```bash
psql -f examples/01-hello.sql
```

Each file assumes `postr` is installed and can create the extension in the current database:

```sql
CREATE EXTENSION IF NOT EXISTS postr;
```

The `.sql` files are also part of the standard regression surface. `cargo pgrx test pg17`
executes the actual SQL files through host-side integration tests so the cookbook stays honest.

There are also app-side Ruby examples using the `pg` gem, including [10-pg-client.rb](10-pg-client.rb) for the smallest client round-trip and [12-pg-order-decision-engine.rb](12-pg-order-decision-engine.rb) for the full showcase flow.

To run an app-side example:

```bash
gem install pg
DATABASE_URL=postgresql://postgres:postgres@127.0.0.1:5432/postr \
  ruby examples/12-pg-order-decision-engine.rb
```

Suggested order:

- [01-hello.sql](01-hello.sql): the smallest native `LANGUAGE ruby` function and a simple `DO LANGUAGE ruby` block
- [02-postr-queries.sql](02-postr-queries.sql): `Postr.exec`, `Postr.select`, `Postr.first`, and `Postr.value` with bind params
- [03-explicit-types.sql](03-explicit-types.sql): `Postr.param(...)` for UUIDs and empty arrays
- [04-transactions.sql](04-transactions.sql): `Postr.transaction { ... }` as a savepoint-like helper
- [05-setof.sql](05-setof.sql): `RETURNS SETOF` functions using both arrays and `yield`
- [06-triggers.sql](06-triggers.sql): row-level trigger functions with `trigger`, `new`, and `old`
- [07-curated-requires.sql](07-curated-requires.sql): how to expose approved Ruby helpers through the curated `require` policy
- [08-rules-engine.sql](08-rules-engine.sql): a data-driven rules engine where PostgreSQL stores rules and Ruby evaluates them
- [09-ruby-first.sql](09-ruby-first.sql): the most Ruby-feeling pattern, where `Postr` is used like a tiny in-database Ruby DB API
- [10-pg-client.rb](10-pg-client.rb): a client-side Ruby script using the `pg` gem to call PostgreSQL, which then runs a native `LANGUAGE ruby` function
- [11-order-decision-engine.sql](11-order-decision-engine.sql): the full showcase example with JSONB payloads, Ruby triggers, relational rules, transactional decisioning, audit rows, and a `SETOF` explainer
- [12-pg-order-decision-engine.rb](12-pg-order-decision-engine.rb): the same order-decision engine driven from an external Ruby app over libpq

The examples are intentionally small. They are meant to teach the shape of the API, not show every supported type in one file.
