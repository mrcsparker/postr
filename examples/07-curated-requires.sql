-- 07-curated-requires.sql
--
-- `postr` can expose approved Ruby helpers through PostgreSQL-backed policy.
-- This example shows the shape of the setup. It assumes you have already put a
-- `postr_helpers.rb` file in `/opt/postr/ruby`.

CREATE EXTENSION IF NOT EXISTS postr;

SET postr.extra_load_paths = '/opt/postr/ruby';
SET postr.allowed_requires = 'postr_helpers';

DROP FUNCTION IF EXISTS public.ruby_require_demo(text);

CREATE FUNCTION public.ruby_require_demo(name text)
RETURNS text
LANGUAGE ruby
AS $ruby$
  require "postr_helpers"

  def call(name:)
    PostrHelpers.greet(name)
  end
$ruby$;

SELECT public.ruby_require_demo('Ada');
