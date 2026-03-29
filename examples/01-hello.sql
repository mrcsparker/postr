-- 01-hello.sql
--
-- Smallest useful `LANGUAGE ruby` function, plus an inline `DO LANGUAGE ruby` block.

CREATE EXTENSION IF NOT EXISTS postr;

DROP FUNCTION IF EXISTS public.ruby_greet(text, boolean);

CREATE FUNCTION public.ruby_greet(name text, excited boolean)
RETURNS text
LANGUAGE ruby
AS $ruby$
  def call(name:, excited:)
    greeting = "hello, #{name}"
    excited ? "#{greeting}!" : greeting
  end
$ruby$;

SELECT public.ruby_greet('postgres', false);
SELECT public.ruby_greet('postgres', true);

DO $ruby$
  Postr.notice("hello from inline ruby")
$ruby$ LANGUAGE ruby;
