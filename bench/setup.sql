CREATE EXTENSION IF NOT EXISTS postr;

CREATE OR REPLACE FUNCTION public.postr_bench_sql_identity(value text)
RETURNS text
LANGUAGE sql
IMMUTABLE
STRICT
PARALLEL SAFE
AS $sql$
  SELECT value
$sql$;

CREATE OR REPLACE FUNCTION public.postr_bench_plpgsql_identity(value text)
RETURNS text
LANGUAGE plpgsql
IMMUTABLE
STRICT
PARALLEL SAFE
AS $plpgsql$
BEGIN
  RETURN value;
END
$plpgsql$;

CREATE OR REPLACE FUNCTION public.postr_bench_ruby_identity(value text)
RETURNS text
LANGUAGE ruby
IMMUTABLE
STRICT
PARALLEL UNSAFE
AS $ruby$
  def call(value:)
    value
  end
$ruby$;

CREATE OR REPLACE FUNCTION public.postr_bench_sql_text_pipeline(value text)
RETURNS text
LANGUAGE sql
IMMUTABLE
STRICT
PARALLEL SAFE
AS $sql$
  SELECT regexp_replace(upper(reverse(value)), '[AEIOU]', 'X', 'g') || ':' || length(value)::text
$sql$;

CREATE OR REPLACE FUNCTION public.postr_bench_plpgsql_text_pipeline(value text)
RETURNS text
LANGUAGE plpgsql
IMMUTABLE
STRICT
PARALLEL SAFE
AS $plpgsql$
BEGIN
  RETURN regexp_replace(upper(reverse(value)), '[AEIOU]', 'X', 'g') || ':' || length(value)::text;
END
$plpgsql$;

CREATE OR REPLACE FUNCTION public.postr_bench_ruby_text_pipeline(value text)
RETURNS text
LANGUAGE ruby
IMMUTABLE
STRICT
PARALLEL UNSAFE
AS $ruby$
  def call(value:)
    transformed = value.reverse.upcase.gsub(/[AEIOU]/, "X")
    "#{transformed}:#{value.length}"
  end
$ruby$;

CREATE OR REPLACE FUNCTION public.postr_bench_sql_json_project(payload jsonb)
RETURNS text
LANGUAGE sql
IMMUTABLE
STRICT
PARALLEL SAFE
AS $sql$
  SELECT
    (payload -> 'user' ->> 'name')
    || ':'
    || upper(payload -> 'user' ->> 'role')
    || ':'
    || jsonb_array_length(payload -> 'tags')::text
    || ':'
    || ((payload ->> 'active')::boolean::int)::text
$sql$;

CREATE OR REPLACE FUNCTION public.postr_bench_plpgsql_json_project(payload jsonb)
RETURNS text
LANGUAGE plpgsql
IMMUTABLE
STRICT
PARALLEL SAFE
AS $plpgsql$
DECLARE
  user_name text;
  user_role text;
  tag_count integer;
  active_flag integer;
BEGIN
  user_name := payload -> 'user' ->> 'name';
  user_role := upper(payload -> 'user' ->> 'role');
  tag_count := jsonb_array_length(payload -> 'tags');
  active_flag := (payload ->> 'active')::boolean::int;
  RETURN user_name || ':' || user_role || ':' || tag_count::text || ':' || active_flag::text;
END
$plpgsql$;

CREATE OR REPLACE FUNCTION public.postr_bench_ruby_json_project(payload jsonb)
RETURNS text
LANGUAGE ruby
IMMUTABLE
STRICT
PARALLEL UNSAFE
AS $ruby$
  def call(payload:)
    user = payload.fetch("user")
    "#{user.fetch("name")}:#{user.fetch("role").upcase}:#{payload.fetch("tags").length}:#{payload.fetch("active") ? 1 : 0}"
  end
$ruby$;

CREATE OR REPLACE FUNCTION public.postr_bench_sql_array_reduce(items integer[])
RETURNS bigint
LANGUAGE sql
IMMUTABLE
STRICT
PARALLEL SAFE
AS $sql$
  SELECT COALESCE(sum(value::bigint * value::bigint), 0)
  FROM unnest(items) AS value
  WHERE value % 2 = 1
$sql$;

CREATE OR REPLACE FUNCTION public.postr_bench_plpgsql_array_reduce(items integer[])
RETURNS bigint
LANGUAGE plpgsql
IMMUTABLE
STRICT
PARALLEL SAFE
AS $plpgsql$
DECLARE
  value integer;
  total bigint := 0;
BEGIN
  FOREACH value IN ARRAY items LOOP
    IF value % 2 = 1 THEN
      total := total + value::bigint * value::bigint;
    END IF;
  END LOOP;

  RETURN total;
END
$plpgsql$;

CREATE OR REPLACE FUNCTION public.postr_bench_ruby_array_reduce(items integer[])
RETURNS bigint
LANGUAGE ruby
IMMUTABLE
STRICT
PARALLEL UNSAFE
AS $ruby$
  def call(items:)
    items.select(&:odd?).sum { |value| value * value }
  end
$ruby$;
