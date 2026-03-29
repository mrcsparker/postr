-- 06-triggers.sql
--
-- Trigger functions use the same `def call(...)` model and receive `trigger`,
-- `new`, and `old` when those values exist.

CREATE EXTENSION IF NOT EXISTS postr;

DROP TABLE IF EXISTS public.postr_trigger_people;
DROP FUNCTION IF EXISTS public.ruby_fill_slug();

CREATE TABLE public.postr_trigger_people(
  name text NOT NULL,
  slug text,
  touched text
);

CREATE FUNCTION public.ruby_fill_slug()
RETURNS trigger
LANGUAGE ruby
AS $ruby$
  def call(trigger:, new:)
    return new unless trigger.before? && trigger.insert?

    new["slug"] = new["name"].downcase.gsub(/\s+/, "-")
    new["touched"] = "#{trigger.level}-#{trigger.op}"
    new
  end
$ruby$;

CREATE TRIGGER ruby_fill_slug
BEFORE INSERT ON public.postr_trigger_people
FOR EACH ROW
EXECUTE PROCEDURE public.ruby_fill_slug();

INSERT INTO public.postr_trigger_people(name) VALUES ('Ada Lovelace');
SELECT * FROM public.postr_trigger_people;
