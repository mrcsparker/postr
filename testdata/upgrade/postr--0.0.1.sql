-- Historical install fixture used by pg_test upgrade regressions.
CREATE SCHEMA IF NOT EXISTS postr;

CREATE FUNCTION postr.ruby_call_handler()
RETURNS language_handler
AS 'MODULE_PATHNAME', 'ruby_call_handler'
LANGUAGE C;

CREATE FUNCTION postr.ruby_validator(oid)
RETURNS void
AS 'MODULE_PATHNAME', 'ruby_validator'
LANGUAGE C;

CREATE FUNCTION postr.ruby_inline_handler(internal)
RETURNS void
AS 'MODULE_PATHNAME', 'ruby_inline_handler'
LANGUAGE C;

DO $postr$
BEGIN
    IF EXISTS (
        SELECT 1
        FROM pg_language
        WHERE lanname = 'ruby'
    ) THEN
        IF EXISTS (
            SELECT 1
            FROM pg_language
            WHERE lanname = 'ruby'
              AND lanplcallfoid = 'postr.ruby_call_handler()'::regprocedure
              AND laninline = 'postr.ruby_inline_handler(internal)'::regprocedure
              AND lanvalidator = 'postr.ruby_validator(oid)'::regprocedure
        ) THEN
            RETURN;
        END IF;

        RAISE EXCEPTION 'language ruby already exists and is not managed by postr';
    END IF;

    CREATE LANGUAGE ruby
        HANDLER postr.ruby_call_handler
        INLINE postr.ruby_inline_handler
        VALIDATOR postr.ruby_validator;
END
$postr$;
