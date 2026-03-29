CREATE FUNCTION hello_postr()
RETURNS text
STRICT
LANGUAGE c
AS 'MODULE_PATHNAME', 'hello_postr_wrapper';
