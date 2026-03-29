-- 05-setof.sql
--
-- `RETURNS SETOF` functions can return an array-like object or yield rows.

CREATE EXTENSION IF NOT EXISTS postr;

DROP FUNCTION IF EXISTS public.ruby_series(integer);
DROP FUNCTION IF EXISTS public.ruby_people_setof();

CREATE FUNCTION public.ruby_series(limit_count integer)
RETURNS SETOF integer
LANGUAGE ruby
AS $ruby$
  def call(limit_count:)
    (1..limit_count).to_a
  end
$ruby$;

CREATE FUNCTION public.ruby_people_setof()
RETURNS TABLE(name text, age integer)
LANGUAGE ruby
AS $ruby$
  def call
    yield({ "name" => "Ada", "age" => 37 })
    yield({ "name" => "Grace", "age" => 45 })
    nil
  end
$ruby$;

SELECT * FROM public.ruby_series(5);
SELECT * FROM public.ruby_people_setof();
