-- 11-order-decision-engine.sql
--
-- Showcase flow:
-- - a JSONB order payload arrives from SQL or an external Ruby app
-- - a BEFORE trigger in Ruby normalizes the row, totals the basket, and
--   extracts SQL-array facts
-- - a Ruby function loads relational rules plus prior order history
-- - the decision is persisted as JSONB and a SETOF function explains every step
-- - curated require allows specific stdlib helpers inside LANGUAGE ruby code

CREATE EXTENSION IF NOT EXISTS postr;

SET postr.allowed_requires = 'set,digest,time';

DROP TABLE IF EXISTS public.postr_order_decisions;
DROP TABLE IF EXISTS public.postr_order_audit;
DROP TABLE IF EXISTS public.postr_orders;
DROP TABLE IF EXISTS public.postr_order_rules;
DROP FUNCTION IF EXISTS public.ruby_explain_order_decision(bigint);
DROP FUNCTION IF EXISTS public.ruby_submit_order(uuid, jsonb);
DROP FUNCTION IF EXISTS public.ruby_apply_order_decision(bigint);
DROP FUNCTION IF EXISTS public.ruby_audit_order_status();
DROP FUNCTION IF EXISTS public.ruby_prepare_order();

CREATE TABLE public.postr_order_rules(
  id bigserial PRIMARY KEY,
  name text NOT NULL UNIQUE,
  priority integer NOT NULL,
  stop_on_match boolean NOT NULL DEFAULT false,
  predicate jsonb NOT NULL,
  effect jsonb NOT NULL
);

CREATE TABLE public.postr_orders(
  id bigserial PRIMARY KEY,
  external_id uuid NOT NULL UNIQUE,
  payload jsonb NOT NULL,
  normalized_email text NOT NULL DEFAULT '',
  email_domain text NOT NULL DEFAULT '',
  shipping_country text NOT NULL DEFAULT '',
  coupon_codes text[] NOT NULL DEFAULT '{}',
  sku_list text[] NOT NULL DEFAULT '{}',
  item_tags text[] NOT NULL DEFAULT '{}',
  item_count integer NOT NULL DEFAULT 0,
  subtotal_cents integer NOT NULL DEFAULT 0,
  risk_fingerprint text NOT NULL DEFAULT '',
  decision_status text NOT NULL DEFAULT 'pending',
  created_at timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE public.postr_order_decisions(
  order_id bigint PRIMARY KEY REFERENCES public.postr_orders(id) ON DELETE CASCADE,
  facts jsonb NOT NULL,
  matched_rules jsonb NOT NULL,
  decision jsonb NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE public.postr_order_audit(
  id bigserial PRIMARY KEY,
  order_id bigint NOT NULL REFERENCES public.postr_orders(id) ON DELETE CASCADE,
  event_type text NOT NULL,
  details jsonb NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now()
);

INSERT INTO public.postr_order_rules(name, priority, stop_on_match, predicate, effect)
VALUES
  (
    'blocked_email_domain',
    10,
    true,
    '{"all":[{"field":"email_domain","op":"in","value":["mailinator.com","blocked.test"]}]}'::jsonb,
    '{"status":"blocked","lane":"fraud_hold","risk_points":100,"reason":"blocked email domain"}'::jsonb
  ),
  (
    'large_order_manual_review',
    20,
    false,
    '{"all":[{"field":"subtotal_cents","op":"gte","value":50000}]}'::jsonb,
    '{"status":"manual_review","review_queue":"high_touch","risk_points":40,"reason":"large order"}'::jsonb
  ),
  (
    'backorder_inventory_hold',
    30,
    false,
    '{"all":[{"field":"item_tags","op":"overlap","value":["backorder"]}]}'::jsonb,
    '{"status":"inventory_hold","lane":"backorder","risk_points":15,"reason":"backordered item present"}'::jsonb
  ),
  (
    'repeat_buyer_discount',
    40,
    false,
    '{"all":[{"field":"prior_approved_orders","op":"gte","value":2}]}'::jsonb,
    '{"discount_bps":1000,"reason":"repeat buyer"}'::jsonb
  ),
  (
    'priority_us_shipping',
    50,
    false,
    '{"all":[{"field":"shipping_country","op":"eq","value":"US"},{"field":"item_tags","op":"overlap","value":["priority"]}]}'::jsonb,
    '{"lane":"priority","reason":"priority-tagged item shipping in US"}'::jsonb
  ),
  (
    'vip_coupon_boost',
    60,
    false,
    '{"all":[{"field":"coupon_codes","op":"overlap","value":["VIP"]}]}'::jsonb,
    '{"discount_bps":1500,"lane":"priority","reason":"VIP coupon applied"}'::jsonb
  );

CREATE FUNCTION public.ruby_prepare_order()
RETURNS trigger
LANGUAGE ruby
AS $ruby$
  require "set"
  require "digest"

  def call(trigger:, new:)
    return new unless trigger.before?

    payload = new.fetch("payload")
    items = Array(payload["items"])
    coupon_codes = Array(payload["coupon_codes"]).map { |code| code.to_s.upcase }.uniq.sort
    normalized_email = payload.fetch("customer_email").to_s.strip.downcase
    shipping_country = payload.fetch("shipping_country").to_s.upcase

    sku_list = []
    item_tags = Set.new
    item_count = 0
    subtotal_cents = 0

    items.each do |item|
      quantity = item.fetch("quantity").to_i
      price_cents = item.fetch("price_cents").to_i

      item_count += quantity
      subtotal_cents += quantity * price_cents
      sku_list << item.fetch("sku").to_s.upcase

      Array(item["tags"]).each do |tag|
        item_tags << tag.to_s.downcase
      end
    end

    new["normalized_email"] = normalized_email
    new["email_domain"] = normalized_email.split("@", 2).last.to_s
    new["shipping_country"] = shipping_country
    new["coupon_codes"] = coupon_codes
    new["sku_list"] = sku_list.uniq.sort
    new["item_tags"] = item_tags.to_a.sort
    new["item_count"] = item_count
    new["subtotal_cents"] = subtotal_cents
    new["risk_fingerprint"] = Digest::SHA256.hexdigest(
      [
        new["external_id"].to_s,
        normalized_email,
        shipping_country,
        new["sku_list"].join(","),
        coupon_codes.join(",")
      ].join("|")
    )

    new
  end
$ruby$;

CREATE FUNCTION public.ruby_audit_order_status()
RETURNS trigger
LANGUAGE ruby
AS $ruby$
  def call(trigger:, new:, old:)
    return nil unless trigger.after? && trigger.update?
    return nil if old["decision_status"] == new["decision_status"]

    Postr.exec(
      "INSERT INTO public.postr_order_audit(order_id, event_type, details) VALUES ($1, $2, $3)",
      new["id"],
      "decision_status_changed",
      {
        "from" => old["decision_status"],
        "to" => new["decision_status"],
        "trigger" => trigger.name,
        "risk_fingerprint" => new["risk_fingerprint"]
      }
    )

    nil
  end
$ruby$;

CREATE FUNCTION public.ruby_apply_order_decision(order_id bigint)
RETURNS jsonb
LANGUAGE ruby
AS $ruby$
  require "time"

  class OrderDecisionEngine
    def initialize(rules)
      @rules = rules.sort_by { |rule| [rule["priority"], rule["id"]] }
    end

    def evaluate(facts)
      decision = {
        "status" => "approved",
        "lane" => "standard",
        "review_queue" => nil,
        "risk_points" => 0,
        "discount_bps" => 0,
        "discount_cents" => 0,
        "final_total_cents" => facts["subtotal_cents"],
        "requires_human" => false,
        "reasons" => []
      }
      matched = []

      @rules.each do |rule|
        next unless matches_rule?(facts, rule["predicate"])

        matched << {
          "id" => rule["id"],
          "name" => rule["name"],
          "priority" => rule["priority"],
          "predicate" => rule["predicate"],
          "effect" => rule["effect"]
        }

        apply_effect!(decision, rule["effect"])

        break if rule["stop_on_match"]
      end

      finalize!(decision, facts, matched)

      {
        "facts" => facts,
        "matched" => matched,
        "decision" => decision
      }
    end

    private

    def matches_rule?(facts, predicate)
      Array(predicate["all"]).all? { |condition| matches_condition?(facts, condition) }
    end

    def matches_condition?(facts, condition)
      actual = facts[condition["field"]]
      expected = condition["value"]

      case condition["op"]
      when "eq" then actual == expected
      when "gte" then !actual.nil? && actual >= expected
      when "lte" then !actual.nil? && actual <= expected
      when "in" then Array(expected).include?(actual)
      when "overlap" then !(Array(actual) & Array(expected)).empty?
      else
        raise ArgumentError, "unknown rule op: #{condition["op"]}"
      end
    end

    def apply_effect!(decision, effect)
      decision["status"] = effect["status"] if effect.key?("status")
      decision["lane"] = effect["lane"] if effect.key?("lane")
      decision["review_queue"] = effect["review_queue"] if effect.key?("review_queue")
      decision["risk_points"] += effect["risk_points"].to_i if effect["risk_points"]

      if effect["discount_bps"]
        decision["discount_bps"] = [decision["discount_bps"], effect["discount_bps"].to_i].max
      end

      decision["reasons"] << effect["reason"] if effect["reason"]
    end

    def finalize!(decision, facts, matched)
      decision["reasons"] = decision["reasons"].uniq
      decision["matched_rule_names"] = matched.map { |rule| rule["name"] }
      decision["discount_cents"] = (facts["subtotal_cents"] * decision["discount_bps"]) / 10_000
      decision["final_total_cents"] = facts["subtotal_cents"] - decision["discount_cents"]
      decision["requires_human"] = %w[manual_review blocked inventory_hold].include?(decision["status"])
      decision["shipping_message"] =
        case decision["lane"]
        when "priority" then "expedite pick-pack"
        when "backorder" then "hold until inventory is available"
        when "fraud_hold" then "do not release to fulfillment"
        else "route to the standard queue"
        end

      if decision["status"] == "approved" && decision["risk_points"] >= 60
        decision["status"] = "manual_review"
        decision["review_queue"] ||= "risk"
        decision["requires_human"] = true
        decision["reasons"] << "risk score crossed the manual review threshold"
      end
    end
  end

  def load_order(order_id)
    Postr.first(
      <<~SQL,
        SELECT
          id,
          external_id,
          normalized_email,
          email_domain,
          shipping_country,
          coupon_codes,
          sku_list,
          item_tags,
          item_count,
          subtotal_cents,
          risk_fingerprint,
          created_at
        FROM public.postr_orders
        WHERE id = $1
      SQL
      order_id
    )
  end

  def load_rules
    Postr.select(<<~SQL)
      SELECT id, name, priority, stop_on_match, predicate, effect
      FROM public.postr_order_rules
      ORDER BY priority, id
    SQL
  end

  def build_facts(order)
    prior_approved_orders = Postr.value(
      "SELECT count(*) FROM public.postr_orders WHERE normalized_email = $1 AND decision_status = 'approved' AND id <> $2",
      order["normalized_email"],
      order["id"]
    )
    prior_approved_revenue_cents = Postr.value(
      "SELECT coalesce(sum(subtotal_cents), 0) FROM public.postr_orders WHERE normalized_email = $1 AND decision_status = 'approved' AND id <> $2",
      order["normalized_email"],
      order["id"]
    )

    {
      "order_id" => order["id"],
      "external_id" => order["external_id"].to_s,
      "normalized_email" => order["normalized_email"],
      "email_domain" => order["email_domain"],
      "shipping_country" => order["shipping_country"],
      "coupon_codes" => order["coupon_codes"],
      "sku_list" => order["sku_list"],
      "item_tags" => order["item_tags"],
      "item_count" => order["item_count"],
      "subtotal_cents" => order["subtotal_cents"],
      "risk_fingerprint" => order["risk_fingerprint"],
      "created_at" => order["created_at"].utc.iso8601,
      "prior_approved_orders" => prior_approved_orders,
      "prior_approved_revenue_cents" => prior_approved_revenue_cents
    }
  end

  def persist_result(order_id, result)
    decision = result["decision"]

    Postr.exec(
      "UPDATE public.postr_orders SET decision_status = $2 WHERE id = $1",
      order_id,
      decision["status"]
    )

    Postr.exec(
      <<~SQL,
        INSERT INTO public.postr_order_decisions(order_id, facts, matched_rules, decision)
        VALUES ($1, $2, $3, $4)
        ON CONFLICT (order_id)
        DO UPDATE SET
          facts = EXCLUDED.facts,
          matched_rules = EXCLUDED.matched_rules,
          decision = EXCLUDED.decision,
          updated_at = now()
      SQL
      order_id,
      Postr.param(result["facts"], "jsonb"),
      Postr.param(result["matched"], "jsonb"),
      Postr.param(result["decision"], "jsonb")
    )

    Postr.exec(
      "INSERT INTO public.postr_order_audit(order_id, event_type, details) VALUES ($1, $2, $3)",
      order_id,
      "decision_snapshot_saved",
      {
        "matched_rule_names" => decision["matched_rule_names"],
        "status" => decision["status"],
        "lane" => decision["lane"]
      }
    )
  end

  def call(order_id:)
    order = load_order(order_id)
    raise ArgumentError, "unknown order id #{order_id}" unless order

    result = OrderDecisionEngine.new(load_rules).evaluate(build_facts(order))
    persist_result(order_id, result)

    if result.dig("decision", "requires_human")
      Postr.warn("order #{order["external_id"]} routed to #{result.dig("decision", "status")}")
    else
      Postr.notice("order #{order["external_id"]} approved for #{result.dig("decision", "lane")}")
    end

    result
  end
$ruby$;

CREATE FUNCTION public.ruby_submit_order(external_id uuid, payload jsonb)
RETURNS jsonb
LANGUAGE ruby
AS $ruby$
  def call(external_id:, payload:)
    Postr.transaction do
      order = Postr.first(
        <<~SQL,
          INSERT INTO public.postr_orders(external_id, payload)
          VALUES ($1, $2)
          RETURNING
            id,
            external_id,
            normalized_email,
            shipping_country,
            subtotal_cents,
            item_count,
            coupon_codes,
            sku_list,
            item_tags,
            risk_fingerprint
        SQL
        external_id,
        payload
      )

      Postr.exec(
        "INSERT INTO public.postr_order_audit(order_id, event_type, details) VALUES ($1, $2, $3)",
        order["id"],
        "submitted",
        {
          "external_id" => order["external_id"].to_s,
          "subtotal_cents" => order["subtotal_cents"],
          "item_count" => order["item_count"],
          "coupon_codes" => order["coupon_codes"],
          "sku_list" => order["sku_list"]
        }
      )

      decision_result = Postr.value("SELECT public.ruby_apply_order_decision($1)", order["id"])

      {
        "order_id" => order["id"],
        "external_id" => order["external_id"].to_s,
        "normalized_email" => order["normalized_email"],
        "shipping_country" => order["shipping_country"],
        "subtotal_cents" => order["subtotal_cents"],
        "sku_list" => order["sku_list"],
        "item_tags" => order["item_tags"],
        "risk_fingerprint" => order["risk_fingerprint"],
        "decision" => decision_result["decision"],
        "matched_rules" => decision_result["matched"]
      }
    end
  end
$ruby$;

CREATE FUNCTION public.ruby_explain_order_decision(order_id bigint)
RETURNS TABLE(step integer, stage text, detail jsonb)
LANGUAGE ruby
AS $ruby$
  def call(order_id:)
    snapshot = Postr.first(
      "SELECT facts, matched_rules, decision FROM public.postr_order_decisions WHERE order_id = $1",
      order_id
    )
    raise ArgumentError, "missing decision snapshot for order #{order_id}" unless snapshot

    step_number = 1
    yield({ "step" => step_number, "stage" => "facts", "detail" => snapshot["facts"] })
    step_number += 1

    Array(snapshot["matched_rules"]).each do |rule|
      yield({ "step" => step_number, "stage" => "matched_rule", "detail" => rule })
      step_number += 1
    end

    Postr.select(
      "SELECT event_type, details FROM public.postr_order_audit WHERE order_id = $1 ORDER BY id",
      order_id
    ) do |event|
      yield({
        "step" => step_number,
        "stage" => event["event_type"],
        "detail" => event["details"]
      })
      step_number += 1
    end

    yield({
      "step" => step_number,
      "stage" => "final_decision",
      "detail" => snapshot["decision"]
    })

    nil
  end
$ruby$;

CREATE TRIGGER ruby_prepare_order
BEFORE INSERT OR UPDATE OF payload ON public.postr_orders
FOR EACH ROW
EXECUTE PROCEDURE public.ruby_prepare_order();

CREATE TRIGGER ruby_audit_order_status
AFTER UPDATE OF decision_status ON public.postr_orders
FOR EACH ROW
EXECUTE PROCEDURE public.ruby_audit_order_status();

DO $ruby$
  historical_orders = [
    [
      "00000000-0000-0000-0000-000000000001",
      {
        "customer_email" => "ada@analytical.engine",
        "shipping_country" => "US",
        "coupon_codes" => ["WELCOME"],
        "items" => [
          { "sku" => "ANALYTIC-ENGINE", "quantity" => 1, "price_cents" => 12000, "tags" => ["priority"] }
        ]
      }
    ],
    [
      "00000000-0000-0000-0000-000000000002",
      {
        "customer_email" => "ada@analytical.engine",
        "shipping_country" => "US",
        "coupon_codes" => [],
        "items" => [
          { "sku" => "BRASS-GEARS", "quantity" => 2, "price_cents" => 8000, "tags" => ["standard"] }
        ]
      }
    ]
  ]

  historical_orders.each do |external_id, payload|
    order = Postr.first(
      <<~SQL,
        INSERT INTO public.postr_orders(external_id, payload, decision_status)
        VALUES ($1, $2, $3)
        RETURNING id
      SQL
      Postr.param(external_id, "uuid"),
      payload,
      "approved"
    )

    Postr.exec(
      "INSERT INTO public.postr_order_audit(order_id, event_type, details) VALUES ($1, $2, $3)",
      order["id"],
      "seed_history",
      {
        "source" => "DO LANGUAGE ruby",
        "external_id" => external_id
      }
    )
  end
$ruby$ LANGUAGE ruby;

-- Demo Calls

SELECT public.ruby_submit_order(
  '11111111-1111-1111-1111-111111111111'::uuid,
  '{
    "customer_email":"Ada@Analytical.Engine",
    "shipping_country":"us",
    "coupon_codes":["VIP","LAUNCH"],
    "items":[
      {"sku":"ANALYTIC-ENGINE","quantity":1,"price_cents":35000,"tags":["priority","fragile"]},
      {"sku":"BRASS-GEARS","quantity":2,"price_cents":9000,"tags":["priority"]}
    ]
  }'::jsonb
);

SELECT * FROM public.ruby_explain_order_decision(
  (
    SELECT id
    FROM public.postr_orders
    WHERE external_id = '11111111-1111-1111-1111-111111111111'::uuid
  )::bigint
);
