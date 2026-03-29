-- 03-explicit-types.sql
--
-- Reach for `Postr.param(value, type)` when Ruby does not carry enough type
-- information for PostgreSQL to infer the right SQL type on its own.

CREATE EXTENSION IF NOT EXISTS postr;

DROP FUNCTION IF EXISTS public.ruby_typed_params();

CREATE FUNCTION public.ruby_typed_params()
RETURNS jsonb
LANGUAGE ruby
AS $ruby$
  def call
    chosen_id = Postr.param("00000000-0000-0000-0000-000000000001", "uuid")
    empty_ids = Postr.param([], "integer[]")

    {
      uuid_text: Postr.value("SELECT $1::text", chosen_id),
      empty_count: Postr.value("SELECT cardinality($1)", empty_ids)
    }
  end
$ruby$;

SELECT public.ruby_typed_params();
