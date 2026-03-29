#!/usr/bin/env ruby

# App-side Ruby calls PostgreSQL over libpq via the `pg` gem.
# Inside PostgreSQL, the `LANGUAGE ruby` function below uses `Postr.*` helpers,
# so the full path is:
#
#   Ruby app -> PostgreSQL -> embedded Ruby in postr

require "json"

begin
  require "pg"
rescue LoadError
  abort "install the pg gem first: gem install pg"
end

DATABASE_URL = ENV.fetch(
  "DATABASE_URL",
  "postgresql://postgres:postgres@127.0.0.1:5432/postr"
)

def ensure_postr_extension!(conn)
  installed = conn.exec(<<~SQL).first.fetch("installed") == "t"
    SELECT EXISTS (
      SELECT 1
      FROM pg_extension
      WHERE extname = 'postr'
    ) AS installed
  SQL

  return if installed

  conn.exec("CREATE EXTENSION postr")
end

conn = PG.connect(DATABASE_URL)

begin
  ensure_postr_extension!(conn)

  conn.exec(<<~SQL)
    CREATE TEMP TABLE postr_client_orders(
      id bigserial PRIMARY KEY,
      customer_name text NOT NULL,
      total integer NOT NULL,
      status text NOT NULL
    )
  SQL

  [
    ["Ada", 120, "paid"],
    ["Ada", 80, "paid"],
    ["Ada", 45, "draft"],
    ["Grace", 220, "paid"]
  ].each do |customer_name, total, status|
    conn.exec_params(
      "INSERT INTO postr_client_orders(customer_name, total, status) VALUES ($1, $2, $3)",
      [customer_name, total, status]
    )
  end

  conn.exec(<<~'SQL')
    CREATE OR REPLACE FUNCTION pg_temp.ruby_customer_dashboard(customer_name text)
    RETURNS jsonb
    LANGUAGE ruby
    AS $ruby$
      def call(customer_name:)
        {
          "customer_name" => customer_name,
          "paid_revenue" => Postr.value(
            "SELECT coalesce(sum(total), 0) FROM postr_client_orders WHERE customer_name = $1 AND status = $2",
            customer_name,
            "paid"
          ),
          "latest_order" => Postr.first(
            "SELECT id, total, status FROM postr_client_orders WHERE customer_name = $1 ORDER BY id DESC LIMIT 1",
            customer_name
          ),
          "paid_orders" => Postr.select(
            "SELECT id, total FROM postr_client_orders WHERE customer_name = $1 AND status = $2 ORDER BY id",
            customer_name,
            "paid"
          )
        }
      end
    $ruby$
  SQL

  row = conn.exec_params(
    "SELECT pg_temp.ruby_customer_dashboard($1)::text AS dashboard",
    ["Ada"]
  ).first

  puts "Ruby app -> PostgreSQL -> embedded Ruby"
  puts JSON.pretty_generate(JSON.parse(row.fetch("dashboard")))
ensure
  conn.close
end
