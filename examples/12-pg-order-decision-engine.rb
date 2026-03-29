#!/usr/bin/env ruby

# App-side Ruby uses the `pg` gem to submit a JSONB order payload. PostgreSQL
# then runs the native `LANGUAGE ruby` decision engine defined in
# `11-order-decision-engine.sql`.

require "json"
require "pathname"
require "securerandom"

begin
  require "pg"
rescue LoadError
  abort "install the pg gem first: gem install pg"
end

DATABASE_URL = ENV.fetch(
  "DATABASE_URL",
  "postgresql://postgres:postgres@127.0.0.1:5432/postr"
)

def showcase_setup_sql
  sql = Pathname(__dir__).join("11-order-decision-engine.sql").read
  sql.split(/^-- Demo Calls$/).first
end

def submit_order(conn, external_id, payload)
  row = conn.exec_params(
    "SELECT public.ruby_submit_order($1::uuid, $2::jsonb)::text AS result",
    [external_id, JSON.generate(payload)]
  ).first

  JSON.parse(row.fetch("result"))
end

def explain_order(conn, order_id)
  conn.exec_params(
    <<~SQL,
      SELECT step, stage, detail::text AS detail
      FROM public.ruby_explain_order_decision($1::bigint)
      ORDER BY step
    SQL
    [order_id]
  ).map do |row|
    {
      "step" => row.fetch("step").to_i,
      "stage" => row.fetch("stage"),
      "detail" => JSON.parse(row.fetch("detail"))
    }
  end
end

payload = {
  customer_email: "Ada@Analytical.Engine",
  shipping_country: "us",
  coupon_codes: %w[VIP LAUNCH],
  items: [
    {
      sku: "ANALYTIC-ENGINE",
      quantity: 1,
      price_cents: 35_000,
      tags: %w[priority fragile]
    },
    {
      sku: "BRASS-GEARS",
      quantity: 2,
      price_cents: 9_000,
      tags: %w[priority]
    }
  ]
}

conn = PG.connect(DATABASE_URL)

begin
  conn.exec(showcase_setup_sql)

  external_id = SecureRandom.uuid
  result = submit_order(conn, external_id, payload)
  trace = explain_order(conn, result.fetch("order_id"))

  puts "Ruby app -> PostgreSQL -> embedded Ruby"
  puts
  puts "Submission result"
  puts JSON.pretty_generate(result)
  puts
  puts "Decision trace"

  trace.each do |step|
    puts "Step #{step.fetch("step")} - #{step.fetch("stage")}"
    puts JSON.pretty_generate(step.fetch("detail"))
    puts
  end
ensure
  conn.close
end
