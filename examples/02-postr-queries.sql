-- 02-postr-queries.sql
--
-- The `Postr` query helpers are the ergonomic standard library for Ruby code.

CREATE EXTENSION IF NOT EXISTS postr;

DROP FUNCTION IF EXISTS public.ruby_people_demo();

CREATE FUNCTION public.ruby_people_demo()
RETURNS jsonb
LANGUAGE ruby
AS $ruby$
  def call
    Postr.exec("CREATE TEMP TABLE IF NOT EXISTS postr_people(name text, age integer)")
    Postr.exec("TRUNCATE postr_people")

    Postr.exec(
      "INSERT INTO postr_people(name, age) VALUES ($1, $2), ($3, $4)",
      "Ada", 37, "Grace", 45
    )

    {
      rows: Postr.select("SELECT name, age FROM postr_people ORDER BY age"),
      first: Postr.first("SELECT name, age FROM postr_people WHERE name = $1", "Ada"),
      value: Postr.value("SELECT count(*) FROM postr_people WHERE age >= $1", 40)
    }
  end
$ruby$;

SELECT public.ruby_people_demo();
