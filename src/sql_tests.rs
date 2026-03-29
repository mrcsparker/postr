//! SQL-level regression tests for the native `LANGUAGE ruby` path.

#[pgrx::pg_schema]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};

    use pgrx::Spi;
    use pgrx::prelude::*;

    fn reset_function(signature: &str) {
        Spi::run(&format!("DROP FUNCTION IF EXISTS {signature}")).unwrap();
    }

    fn sql_literal(value: &str) -> String {
        format!("'{}'", value.replace('\'', "''"))
    }

    fn test_asset_dir(name: &str) -> PathBuf {
        let sanitized = name.replace(|character: char| !character.is_ascii_alphanumeric(), "_");
        let path = std::env::temp_dir()
            .join("postr-sql-assets")
            .join(sanitized);
        fs::create_dir_all(&path).unwrap();
        path
    }

    fn write_file(path: &Path, contents: &str) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, contents).unwrap();
    }

    #[pg_test]
    fn upgrade_regression_bootstrap() {}

    #[pg_test]
    fn ruby_language_maps_common_types() {
        reset_function("public.ruby_native_types(numeric, date, timestamp, jsonb)");
        Spi::run(
            r#"
            CREATE FUNCTION public.ruby_native_types(n numeric, d date, ts timestamp, j jsonb)
            RETURNS jsonb
            LANGUAGE ruby
            AS $ruby$
              def call(n:, d:, ts:, j:)
                {
                  numeric_class: n.class.name,
                  numeric_value: n.to_s("F"),
                  date_class: d.class.name,
                  date_value: d.iso8601,
                  ts_class: ts.class.name,
                  ts_year: ts.year,
                  json_class: j.class.name,
                  json_name: j["name"],
                  json_items: j["items"]
                }
              end
            $ruby$;
            "#,
        )
        .unwrap();

        let result = Spi::get_one::<pgrx::JsonB>(
            r#"
            SELECT public.ruby_native_types(
                12.34::numeric,
                DATE '2026-03-28',
                TIMESTAMP '2026-03-28 09:10:11.123456',
                '{"name":"Ada","items":[1,2]}'::jsonb
            )
            "#,
        )
        .unwrap()
        .expect("ruby_native_types should return a value");

        assert_eq!(
            result.0,
            serde_json::json!({
                "numeric_class": "BigDecimal",
                "numeric_value": "12.34",
                "date_class": "Date",
                "date_value": "2026-03-28",
                "ts_class": "Time",
                "ts_year": 2026,
                "json_class": "Hash",
                "json_name": "Ada",
                "json_items": [1, 2]
            })
        );
    }

    #[pg_test]
    fn language_ruby_should_round_trip_numeric_returns() {
        reset_function("public.ruby_roundtrip_numeric(numeric)");
        Spi::run(
            r#"
            CREATE FUNCTION public.ruby_roundtrip_numeric(n numeric)
            RETURNS numeric
            LANGUAGE ruby
            AS $ruby$
              def call(n:)
                n + BigDecimal("0.66")
              end
            $ruby$;
            "#,
        )
        .unwrap();

        let result =
            Spi::get_one::<String>("SELECT public.ruby_roundtrip_numeric(1.34::numeric)::text")
                .unwrap()
                .expect("ruby_roundtrip_numeric should return a value");

        assert_eq!(result, "2.0");
    }

    #[pg_test]
    fn language_ruby_should_round_trip_date_returns() {
        reset_function("public.ruby_roundtrip_date(date)");
        Spi::run(
            r#"
            CREATE FUNCTION public.ruby_roundtrip_date(d date)
            RETURNS date
            LANGUAGE ruby
            AS $ruby$
              def call(d:)
                d + 1
              end
            $ruby$;
            "#,
        )
        .unwrap();

        let result =
            Spi::get_one::<String>("SELECT public.ruby_roundtrip_date(DATE '2026-03-28')::text")
                .unwrap()
                .expect("ruby_roundtrip_date should return a value");

        assert_eq!(result, "2026-03-29");
    }

    #[pg_test]
    fn language_ruby_should_round_trip_timestamp_returns() {
        reset_function("public.ruby_roundtrip_ts(timestamp)");
        Spi::run(
            r#"
            CREATE FUNCTION public.ruby_roundtrip_ts(ts timestamp)
            RETURNS timestamp
            LANGUAGE ruby
            AS $ruby$
              def call(ts:)
                ts + 3600
              end
            $ruby$;
            "#,
        )
        .unwrap();

        let result = Spi::get_one::<String>(
            "SELECT public.ruby_roundtrip_ts(TIMESTAMP '2026-03-28 09:10:11')::text",
        )
        .unwrap()
        .expect("ruby_roundtrip_ts should return a value");

        assert_eq!(result, "2026-03-28 10:10:11");
    }

    #[pg_test]
    fn ruby_language_maps_more_native_scalar_types() {
        Spi::run("DROP TYPE IF EXISTS public.postr_mood CASCADE").unwrap();
        reset_function(
            "public.ruby_native_scalar_details(time, timetz, interval, uuid, public.postr_mood, bytea)",
        );

        Spi::run(
            r#"
            CREATE TYPE public.postr_mood AS ENUM ('calm', 'LOUD');

            CREATE FUNCTION public.ruby_native_scalar_details(
              t time,
              tz timetz,
              span interval,
              identifier uuid,
              mood public.postr_mood,
              payload bytea
            )
            RETURNS jsonb
            LANGUAGE ruby
            AS $ruby$
              def call(t:, tz:, span:, identifier:, mood:, payload:)
                {
                  time_class: t.class.name,
                  time_value: t.strftime("%H:%M:%S.%6N"),
                  timetz_class: tz.class.name,
                  timetz_value: tz.strftime("%H:%M:%S.%6N %:z"),
                  interval_class: span.class.name,
                  interval_text: span.to_s,
                  interval_parts: span.to_h,
                  uuid_class: identifier.class.name,
                  uuid_value: identifier.to_s,
                  uuid_bytes_size: identifier.bytes.length,
                  enum_class: mood.class.name,
                  enum_value: mood.to_s,
                  bytea_class: payload.class.name,
                  bytea_encoding: payload.encoding.name,
                  bytea_bytes: payload.bytes
                }
              end
            $ruby$;
            "#,
        )
        .unwrap();

        let result = Spi::get_one::<pgrx::JsonB>(
            r#"
            SELECT public.ruby_native_scalar_details(
                TIME '09:10:11.123456',
                TIME WITH TIME ZONE '09:10:11.123456-05:30',
                INTERVAL '1 month 2 days 3.45 seconds',
                '550e8400-e29b-41d4-a716-446655440000'::uuid,
                'calm'::public.postr_mood,
                decode('00ff10', 'hex')
            )
            "#,
        )
        .unwrap()
        .expect("ruby_native_scalar_details should return a value");

        assert_eq!(
            result.0,
            serde_json::json!({
                "time_class": "Time",
                "time_value": "09:10:11.123456",
                "timetz_class": "Time",
                "timetz_value": "09:10:11.123456 -05:30",
                "interval_class": "Postr::Interval",
                "interval_text": "P1M2DT3.45S",
                "interval_parts": {
                    "months": 1,
                    "days": 2,
                    "microseconds": 3_450_000
                },
                "uuid_class": "Postr::Uuid",
                "uuid_value": "550e8400-e29b-41d4-a716-446655440000",
                "uuid_bytes_size": 16,
                "enum_class": "Symbol",
                "enum_value": "calm",
                "bytea_class": "String",
                "bytea_encoding": "ASCII-8BIT",
                "bytea_bytes": [0, 255, 16]
            })
        );
    }

    #[pg_test]
    fn ruby_language_round_trips_more_native_scalar_returns() {
        Spi::run("DROP TYPE IF EXISTS public.postr_mood CASCADE").unwrap();
        reset_function("public.ruby_roundtrip_time(time)");
        reset_function("public.ruby_roundtrip_timetz(timetz)");
        reset_function("public.ruby_roundtrip_interval(interval)");
        reset_function("public.ruby_roundtrip_uuid(uuid)");
        reset_function("public.ruby_roundtrip_mood(public.postr_mood)");
        reset_function("public.ruby_roundtrip_bytea(bytea)");

        Spi::run(
            r#"
            CREATE TYPE public.postr_mood AS ENUM ('calm', 'LOUD');

            CREATE FUNCTION public.ruby_roundtrip_time(t time)
            RETURNS time
            LANGUAGE ruby
            AS $ruby$
              def call(t:)
                t + 90
              end
            $ruby$;

            CREATE FUNCTION public.ruby_roundtrip_timetz(t timetz)
            RETURNS timetz
            LANGUAGE ruby
            AS $ruby$
              def call(t:)
                t + 90
              end
            $ruby$;

            CREATE FUNCTION public.ruby_roundtrip_interval(span interval)
            RETURNS interval
            LANGUAGE ruby
            AS $ruby$
              def call(span:)
                Postr::Interval.new(
                  months: span.months + 12,
                  days: span.days + 1,
                  microseconds: span.microseconds + 500_000
                )
              end
            $ruby$;

            CREATE FUNCTION public.ruby_roundtrip_uuid(identifier uuid)
            RETURNS uuid
            LANGUAGE ruby
            AS $ruby$
              def call(identifier:)
                Postr::Uuid.new(identifier.to_s.upcase.delete("-"))
              end
            $ruby$;

            CREATE FUNCTION public.ruby_roundtrip_mood(mood public.postr_mood)
            RETURNS public.postr_mood
            LANGUAGE ruby
            AS $ruby$
              def call(mood:)
                mood
              end
            $ruby$;

            CREATE FUNCTION public.ruby_roundtrip_bytea(payload bytea)
            RETURNS bytea
            LANGUAGE ruby
            AS $ruby$
              def call(payload:)
                payload.reverse + "\x7F".b
              end
            $ruby$;
            "#,
        )
        .unwrap();

        let roundtrip_time = Spi::get_one::<String>(
            "SELECT public.ruby_roundtrip_time(TIME '09:10:11.123456')::text",
        )
        .unwrap()
        .expect("ruby_roundtrip_time should return a value");
        let roundtrip_timetz = Spi::get_one::<String>(
            "SELECT public.ruby_roundtrip_timetz(TIME WITH TIME ZONE '09:10:11.123456-05:30')::text",
        )
        .unwrap()
        .expect("ruby_roundtrip_timetz should return a value");
        let roundtrip_interval = Spi::get_one::<pgrx::JsonB>(
            r#"
            SELECT jsonb_build_object(
                'years', EXTRACT(year FROM public.ruby_roundtrip_interval(INTERVAL '1 month 2 days 3.45 seconds')),
                'months', EXTRACT(month FROM public.ruby_roundtrip_interval(INTERVAL '1 month 2 days 3.45 seconds')),
                'days', EXTRACT(day FROM public.ruby_roundtrip_interval(INTERVAL '1 month 2 days 3.45 seconds')),
                'seconds', EXTRACT(second FROM public.ruby_roundtrip_interval(INTERVAL '1 month 2 days 3.45 seconds'))
            )
            "#,
        )
        .unwrap()
        .expect("ruby_roundtrip_interval should return a value");
        let roundtrip_uuid = Spi::get_one::<String>(
            "SELECT public.ruby_roundtrip_uuid('550e8400-e29b-41d4-a716-446655440000'::uuid)::text",
        )
        .unwrap()
        .expect("ruby_roundtrip_uuid should return a value");
        let roundtrip_mood = Spi::get_one::<String>(
            "SELECT public.ruby_roundtrip_mood('calm'::public.postr_mood)::text",
        )
        .unwrap()
        .expect("ruby_roundtrip_mood should return a value");
        let roundtrip_bytea = Spi::get_one::<String>(
            "SELECT encode(public.ruby_roundtrip_bytea(decode('00ff10', 'hex')), 'hex')",
        )
        .unwrap()
        .expect("ruby_roundtrip_bytea should return a value");

        assert_eq!(roundtrip_time, "09:11:41.123456");
        assert_eq!(roundtrip_timetz, "09:11:41.123456-05:30");
        assert_eq!(
            roundtrip_interval.0,
            serde_json::json!({
                "years": 1,
                "months": 1,
                "days": 3,
                "seconds": 3.95
            })
        );
        assert_eq!(roundtrip_uuid, "550e8400-e29b-41d4-a716-446655440000");
        assert_eq!(roundtrip_mood, "calm");
        assert_eq!(roundtrip_bytea, "10ff007f");
    }

    #[pg_test]
    fn ruby_language_maps_networks_and_ranges() {
        reset_function(
            "public.ruby_network_and_ranges(inet, cidr, int4range, numrange, daterange, tsrange, tstzrange)",
        );

        Spi::run(
            r#"
            CREATE FUNCTION public.ruby_network_and_ranges(
              host inet,
              block cidr,
              ids int4range,
              prices numrange,
              days daterange,
              events tsrange,
              meetings tstzrange
            )
            RETURNS jsonb
            LANGUAGE ruby
            AS $ruby$
              def call(host:, block:, ids:, prices:, days:, events:, meetings:)
                {
                  host_class: host.class.name,
                  host: host.to_h,
                  block_class: block.class.name,
                  block: block.to_h,
                  ids_class: ids.class.name,
                  ids: {
                    lower: ids.lower,
                    upper: ids.upper,
                    lower_inclusive: ids.lower_inclusive?,
                    upper_inclusive: ids.upper_inclusive?,
                    empty: ids.empty?,
                    subtype: ids.subtype
                  },
                  prices: {
                    lower: prices.lower.to_s("F"),
                    upper: prices.upper.to_s("F"),
                    lower_inclusive: prices.lower_inclusive?,
                    upper_inclusive: prices.upper_inclusive?,
                    subtype: prices.subtype
                  },
                  days: {
                    lower: days.lower.iso8601,
                    upper: days.upper.iso8601,
                    subtype: days.subtype
                  },
                  events: {
                    lower: events.lower.strftime("%Y-%m-%d %H:%M:%S"),
                    upper: events.upper.strftime("%Y-%m-%d %H:%M:%S"),
                    subtype: events.subtype
                  },
                  meetings: {
                    lower: meetings.lower.getutc.strftime("%Y-%m-%d %H:%M:%S %:z"),
                    upper: meetings.upper.getutc.strftime("%Y-%m-%d %H:%M:%S %:z"),
                    subtype: meetings.subtype
                  }
                }
              end
            $ruby$;
            "#,
        )
        .unwrap();

        let result = Spi::get_one::<pgrx::JsonB>(
            r#"
            SELECT public.ruby_network_and_ranges(
              '192.168.1.42/24'::inet,
              '10.0.0.0/16'::cidr,
              '[1,4)'::int4range,
              '(1.5,9.5]'::numrange,
              '[2026-03-28,2026-04-01)'::daterange,
              '[2026-03-28 09:10:11,2026-03-28 10:10:11)'::tsrange,
              '[2026-03-28 09:10:11-05,2026-03-28 10:10:11-05)'::tstzrange
            )
            "#,
        )
        .unwrap()
        .expect("ruby_network_and_ranges should return a value");

        assert_eq!(
            result.0,
            serde_json::json!({
                "host_class": "Postr::Network",
                "host": {
                    "kind": "inet",
                    "family": "ipv4",
                    "address": "192.168.1.42",
                    "prefix": 24
                },
                "block_class": "Postr::Network",
                "block": {
                    "kind": "cidr",
                    "family": "ipv4",
                    "address": "10.0.0.0",
                    "prefix": 16
                },
                "ids_class": "Postr::Range",
                "ids": {
                    "lower": 1,
                    "upper": 4,
                    "lower_inclusive": true,
                    "upper_inclusive": false,
                    "empty": false,
                    "subtype": "integer"
                },
                "prices": {
                    "lower": "1.5",
                    "upper": "9.5",
                    "lower_inclusive": false,
                    "upper_inclusive": true,
                    "subtype": "numeric"
                },
                "days": {
                    "lower": "2026-03-28",
                    "upper": "2026-04-01",
                    "subtype": "date"
                },
                "events": {
                    "lower": "2026-03-28 09:10:11",
                    "upper": "2026-03-28 10:10:11",
                    "subtype": "timestamp without time zone"
                },
                "meetings": {
                    "lower": "2026-03-28 14:10:11 +00:00",
                    "upper": "2026-03-28 15:10:11 +00:00",
                    "subtype": "timestamp with time zone"
                }
            })
        );
    }

    #[pg_test]
    fn ruby_language_round_trips_network_and_range_returns() {
        reset_function("public.ruby_roundtrip_inet(inet)");
        reset_function("public.ruby_roundtrip_cidr(cidr)");
        reset_function("public.ruby_roundtrip_int4range(int4range)");
        reset_function("public.ruby_roundtrip_daterange(daterange)");

        Spi::run(
            r##"
            CREATE FUNCTION public.ruby_roundtrip_inet(host inet)
            RETURNS inet
            LANGUAGE ruby
            AS $ruby$
              def call(host:)
                Postr::Network.new("#{host.address}/24", kind: :inet)
              end
            $ruby$;

            CREATE FUNCTION public.ruby_roundtrip_cidr(block cidr)
            RETURNS cidr
            LANGUAGE ruby
            AS $ruby$
              def call(block:)
                block
              end
            $ruby$;

            CREATE FUNCTION public.ruby_roundtrip_int4range(ids int4range)
            RETURNS int4range
            LANGUAGE ruby
            AS $ruby$
              def call(ids:)
                Postr::Range.new(
                  lower: ids.lower + 1,
                  upper: ids.upper + 2,
                  lower_inclusive: ids.lower_inclusive?,
                  upper_inclusive: ids.upper_inclusive?,
                  subtype: ids.subtype
                )
              end
            $ruby$;

            CREATE FUNCTION public.ruby_roundtrip_daterange(days daterange)
            RETURNS daterange
            LANGUAGE ruby
            AS $ruby$
              def call(days:)
                Postr::Range.new(
                  lower: days.lower + 1,
                  upper: days.upper + 2,
                  lower_inclusive: days.lower_inclusive?,
                  upper_inclusive: days.upper_inclusive?,
                  subtype: days.subtype
                )
              end
            $ruby$;
            "##,
        )
        .unwrap();

        let roundtrip_inet =
            Spi::get_one::<String>("SELECT public.ruby_roundtrip_inet('192.168.1.42'::inet)::text")
                .unwrap()
                .expect("ruby_roundtrip_inet should return a value");
        let roundtrip_cidr =
            Spi::get_one::<String>("SELECT public.ruby_roundtrip_cidr('10.0.0.0/16'::cidr)::text")
                .unwrap()
                .expect("ruby_roundtrip_cidr should return a value");
        let roundtrip_int4range = Spi::get_one::<String>(
            "SELECT public.ruby_roundtrip_int4range('[1,4)'::int4range)::text",
        )
        .unwrap()
        .expect("ruby_roundtrip_int4range should return a value");
        let roundtrip_daterange = Spi::get_one::<String>(
            "SELECT public.ruby_roundtrip_daterange('[2026-03-28,2026-04-01)'::daterange)::text",
        )
        .unwrap()
        .expect("ruby_roundtrip_daterange should return a value");

        assert_eq!(roundtrip_inet, "192.168.1.42/24");
        assert_eq!(roundtrip_cidr, "10.0.0.0/16");
        assert_eq!(roundtrip_int4range, "[2,6)");
        assert_eq!(roundtrip_daterange, "[2026-03-29,2026-04-03)");
    }

    #[pg_test]
    fn ruby_language_keeps_rare_types_string_backed() {
        reset_function("public.ruby_string_fallbacks(tsvector, point)");
        reset_function("public.ruby_roundtrip_tsvector(tsvector)");
        reset_function("public.ruby_roundtrip_point(point)");

        Spi::run(
            r#"
            CREATE FUNCTION public.ruby_string_fallbacks(vector tsvector, pt point)
            RETURNS jsonb
            LANGUAGE ruby
            AS $ruby$
              def call(vector:, pt:)
                {
                  vector_class: vector.class.name,
                  vector_value: vector,
                  point_class: pt.class.name,
                  point_value: pt
                }
              end
            $ruby$;

            CREATE FUNCTION public.ruby_roundtrip_tsvector(vector tsvector)
            RETURNS tsvector
            LANGUAGE ruby
            AS $ruby$
              def call(vector:)
                vector
              end
            $ruby$;

            CREATE FUNCTION public.ruby_roundtrip_point(pt point)
            RETURNS point
            LANGUAGE ruby
            AS $ruby$
              def call(pt:)
                pt
              end
            $ruby$;
            "#,
        )
        .unwrap();

        let mapped = Spi::get_one::<pgrx::JsonB>(
            r#"
            SELECT public.ruby_string_fallbacks(
              $$'bar':2 'foo':1$$::tsvector,
              '(1.5,2.5)'::point
            )
            "#,
        )
        .unwrap()
        .expect("ruby_string_fallbacks should return a value");
        let roundtrip_tsvector = Spi::get_one::<String>(
            "SELECT public.ruby_roundtrip_tsvector($$'bar':2 'foo':1$$::tsvector)::text",
        )
        .unwrap()
        .expect("ruby_roundtrip_tsvector should return a value");
        let roundtrip_point =
            Spi::get_one::<String>("SELECT public.ruby_roundtrip_point('(1.5,2.5)'::point)::text")
                .unwrap()
                .expect("ruby_roundtrip_point should return a value");

        assert_eq!(
            mapped.0,
            serde_json::json!({
                "vector_class": "String",
                "vector_value": "'bar':2 'foo':1",
                "point_class": "String",
                "point_value": "(1.5,2.5)"
            })
        );
        assert_eq!(roundtrip_tsvector, "'bar':2 'foo':1");
        assert_eq!(roundtrip_point, "(1.5,2.5)");
    }

    #[pg_test]
    fn ruby_language_maps_native_arrays_and_composites() {
        Spi::run("DROP TYPE IF EXISTS public.postr_profile_input CASCADE").unwrap();
        reset_function(
            "public.ruby_native_structures(integer[], integer[], public.postr_profile_input)",
        );

        Spi::run(
            r#"
            CREATE TYPE public.postr_profile_input AS (
              name text,
              aliases text[],
              age integer
            );

            CREATE FUNCTION public.ruby_native_structures(
              nums integer[],
              matrix integer[],
              profile public.postr_profile_input
            )
            RETURNS jsonb
            LANGUAGE ruby
            AS $ruby$
              def call(nums:, matrix:, profile:)
                {
                  nums_class: nums.class.name,
                  nums: nums,
                  matrix: matrix,
                  matrix_row_classes: matrix.map { |row| row.class.name },
                  profile_class: profile.class.name,
                  profile: profile,
                  aliases_class: profile["aliases"].class.name
                }
              end
            $ruby$;
            "#,
        )
        .unwrap();

        let result = Spi::get_one::<pgrx::JsonB>(
            r#"
            SELECT public.ruby_native_structures(
                ARRAY[1, NULL, 3],
                ARRAY[[1, 2], [3, NULL]],
                ROW('Ada', ARRAY['compiler', NULL], 37)::public.postr_profile_input
            )
            "#,
        )
        .unwrap()
        .expect("ruby_native_structures should return a value");

        assert_eq!(
            result.0,
            serde_json::json!({
                "nums_class": "Array",
                "nums": [1, serde_json::Value::Null, 3],
                "matrix": [[1, 2], [3, serde_json::Value::Null]],
                "matrix_row_classes": ["Array", "Array"],
                "profile_class": "Hash",
                "profile": {
                    "name": "Ada",
                    "aliases": ["compiler", serde_json::Value::Null],
                    "age": 37
                },
                "aliases_class": "Array"
            })
        );
    }

    #[pg_test]
    fn ruby_language_maps_domain_wrapped_arrays_and_composites() {
        Spi::run("DROP DOMAIN IF EXISTS public.postr_tag_list CASCADE").unwrap();
        Spi::run("DROP DOMAIN IF EXISTS public.postr_profile_domain CASCADE").unwrap();
        Spi::run("DROP TYPE IF EXISTS public.postr_profile_domain_base CASCADE").unwrap();
        reset_function(
            "public.ruby_domain_inputs(public.postr_tag_list, public.postr_profile_domain)",
        );

        Spi::run(
            r#"
            CREATE TYPE public.postr_profile_domain_base AS (
              name text,
              aliases text[]
            );

            CREATE DOMAIN public.postr_tag_list AS text[]
              CHECK (cardinality(VALUE) <= 4);

            CREATE DOMAIN public.postr_profile_domain AS public.postr_profile_domain_base;

            CREATE FUNCTION public.ruby_domain_inputs(
              tags public.postr_tag_list,
              profile public.postr_profile_domain
            )
            RETURNS jsonb
            LANGUAGE ruby
            AS $ruby$
              def call(tags:, profile:)
                {
                  tags_class: tags.class.name,
                  tags: tags,
                  profile_class: profile.class.name,
                  profile: profile,
                  aliases_class: profile["aliases"].class.name
                }
              end
            $ruby$;
            "#,
        )
        .unwrap();

        let result = Spi::get_one::<pgrx::JsonB>(
            r#"
            SELECT public.ruby_domain_inputs(
                ARRAY['ruby', 'postgres']::public.postr_tag_list,
                ROW('Ada', ARRAY['compiler', 'math'])::public.postr_profile_domain
            )
            "#,
        )
        .unwrap()
        .expect("ruby_domain_inputs should return a value");

        assert_eq!(
            result.0,
            serde_json::json!({
                "tags_class": "Array",
                "tags": ["ruby", "postgres"],
                "profile_class": "Hash",
                "profile": {
                    "name": "Ada",
                    "aliases": ["compiler", "math"]
                },
                "aliases_class": "Array"
            })
        );
    }

    #[pg_test]
    fn ruby_language_supports_domain_wrapped_returns() {
        Spi::run("DROP DOMAIN IF EXISTS public.postr_tag_list CASCADE").unwrap();
        Spi::run("DROP DOMAIN IF EXISTS public.postr_profile_domain CASCADE").unwrap();
        Spi::run("DROP TYPE IF EXISTS public.postr_profile_domain_base CASCADE").unwrap();
        reset_function("public.ruby_domain_tag_list()");
        reset_function("public.ruby_domain_profile()");

        Spi::run(
            r#"
            CREATE TYPE public.postr_profile_domain_base AS (
              name text,
              aliases text[]
            );

            CREATE DOMAIN public.postr_tag_list AS text[]
              CHECK (cardinality(VALUE) <= 4);

            CREATE DOMAIN public.postr_profile_domain AS public.postr_profile_domain_base;

            CREATE FUNCTION public.ruby_domain_tag_list()
            RETURNS public.postr_tag_list
            LANGUAGE ruby
            AS $ruby$
              def call
                ["ruby", "postgres"]
              end
            $ruby$;

            CREATE FUNCTION public.ruby_domain_profile()
            RETURNS public.postr_profile_domain
            LANGUAGE ruby
            AS $ruby$
              def call
                {
                  name: "Ada",
                  aliases: ["compiler", "math"]
                }
              end
            $ruby$;
            "#,
        )
        .unwrap();

        let returned_tags = Spi::get_one::<String>("SELECT public.ruby_domain_tag_list()::text")
            .unwrap()
            .expect("ruby_domain_tag_list should return a value");
        let returned_profile = Spi::get_one::<pgrx::JsonB>(
            r#"
            SELECT to_jsonb((public.ruby_domain_profile())::public.postr_profile_domain_base)
            "#,
        )
        .unwrap()
        .expect("ruby_domain_profile should return a value");

        assert_eq!(returned_tags, "{ruby,postgres}");
        assert_eq!(
            returned_profile.0,
            serde_json::json!({
                "name": "Ada",
                "aliases": ["compiler", "math"]
            })
        );
    }

    #[pg_test(
        error = "LANGUAGE ruby return value violated domain postr_small_tag_list: value for domain postr_small_tag_list violates check constraint \"postr_small_tag_list_check\""
    )]
    fn ruby_language_explains_domain_constraint_failures_for_returns() {
        Spi::run("DROP DOMAIN IF EXISTS public.postr_small_tag_list CASCADE").unwrap();
        reset_function("public.ruby_invalid_domain_tag_list()");

        Spi::run(
            r#"
            CREATE DOMAIN public.postr_small_tag_list AS text[]
              CHECK (cardinality(VALUE) <= 1);

            CREATE FUNCTION public.ruby_invalid_domain_tag_list()
            RETURNS public.postr_small_tag_list
            LANGUAGE ruby
            AS $ruby$
              def call
                ["ruby", "postgres"]
              end
            $ruby$;
            "#,
        )
        .unwrap();

        let _ =
            Spi::get_one::<String>("SELECT public.ruby_invalid_domain_tag_list()::text").unwrap();
    }

    #[pg_test]
    fn ruby_language_handles_nested_domain_arrays() {
        Spi::run("DROP DOMAIN IF EXISTS public.postr_skill_domain_array_outer CASCADE").unwrap();
        Spi::run("DROP DOMAIN IF EXISTS public.postr_skill_domain_array CASCADE").unwrap();
        Spi::run("DROP DOMAIN IF EXISTS public.postr_skill_domain CASCADE").unwrap();
        Spi::run("DROP TYPE IF EXISTS public.postr_skill_row CASCADE").unwrap();
        Spi::run("DROP TYPE IF EXISTS public.postr_nested_mood CASCADE").unwrap();
        reset_function(
            "public.ruby_nested_native_inputs(public.postr_skill_domain_array_outer, public.postr_nested_mood[], bytea[])",
        );
        reset_function("public.ruby_nested_native_return()");

        Spi::run(
            r#"
            CREATE TYPE public.postr_nested_mood AS ENUM ('calm', 'LOUD');

            CREATE TYPE public.postr_skill_row AS (
              name text,
              mood public.postr_nested_mood,
              payload bytea
            );

            CREATE DOMAIN public.postr_skill_domain AS public.postr_skill_row;

            CREATE DOMAIN public.postr_skill_domain_array AS public.postr_skill_domain[]
              CHECK (cardinality(VALUE) = 2);

            CREATE DOMAIN public.postr_skill_domain_array_outer AS public.postr_skill_domain_array
              CHECK (cardinality(VALUE) >= 1);

            CREATE FUNCTION public.ruby_nested_native_inputs(
              skills public.postr_skill_domain_array_outer,
              moods public.postr_nested_mood[],
              payloads bytea[]
            )
            RETURNS jsonb
            LANGUAGE ruby
            AS $ruby$
              def call(skills:, moods:, payloads:)
                {
                  skill_names: skills.map { |row| row["name"] },
                  skill_moods: skills.map { |row| row["mood"].to_s },
                  skill_payloads: skills.map { |row| row["payload"].bytes },
                  moods: moods.map { |row| row.map(&:to_s) },
                  payloads: payloads.map { |row| row.map(&:bytes) }
                }
              end
            $ruby$;

            CREATE FUNCTION public.ruby_nested_native_return()
            RETURNS public.postr_skill_domain_array_outer
            LANGUAGE ruby
            AS $ruby$
              def call
                [
                  {
                    name: "Ada",
                    mood: :calm,
                    payload: "\x00\xff".b
                  },
                  {
                    name: "Grace",
                    mood: :LOUD,
                    payload: "\x10\x20".b
                  }
                ]
              end
            $ruby$;
            "#,
        )
        .unwrap();

        let nested_inputs = Spi::get_one::<pgrx::JsonB>(
            r#"
            SELECT public.ruby_nested_native_inputs(
              ARRAY[
                ROW('Ada', 'calm'::public.postr_nested_mood, decode('00ff', 'hex'))::public.postr_skill_domain,
                ROW('Grace', 'LOUD'::public.postr_nested_mood, decode('1020', 'hex'))::public.postr_skill_domain
              ]::public.postr_skill_domain_array_outer,
              ARRAY[
                ARRAY['calm'::public.postr_nested_mood, 'LOUD'::public.postr_nested_mood],
                ARRAY['LOUD'::public.postr_nested_mood, 'calm'::public.postr_nested_mood]
              ]::public.postr_nested_mood[],
              ARRAY[
                ARRAY[decode('00ff', 'hex'), decode('1020', 'hex')],
                ARRAY[decode('3031', 'hex'), decode('4041', 'hex')]
              ]::bytea[]
            )
            "#,
        )
        .unwrap()
        .expect("ruby_nested_native_inputs should return a value");

        let nested_return = Spi::get_one::<pgrx::JsonB>(
            r#"
            SELECT jsonb_build_object(
              'names',
              ARRAY(
                SELECT (skill::public.postr_skill_row).name
                FROM unnest(public.ruby_nested_native_return()::public.postr_skill_domain_array) AS skill
              ),
              'moods',
              ARRAY(
                SELECT ((skill::public.postr_skill_row).mood)::text
                FROM unnest(public.ruby_nested_native_return()::public.postr_skill_domain_array) AS skill
              ),
              'payloads',
              ARRAY(
                SELECT encode((skill::public.postr_skill_row).payload, 'hex')
                FROM unnest(public.ruby_nested_native_return()::public.postr_skill_domain_array) AS skill
              )
            )
            "#,
        )
        .unwrap()
        .expect("ruby_nested_native_return should return a value");

        assert_eq!(
            nested_inputs.0,
            serde_json::json!({
                "skill_names": ["Ada", "Grace"],
                "skill_moods": ["calm", "LOUD"],
                "skill_payloads": [[0, 255], [16, 32]],
                "moods": [["calm", "LOUD"], ["LOUD", "calm"]],
                "payloads": [[[0, 255], [16, 32]], [[48, 49], [64, 65]]]
            })
        );
        assert_eq!(
            nested_return.0,
            serde_json::json!({
                "names": ["Ada", "Grace"],
                "moods": ["calm", "LOUD"],
                "payloads": ["00ff", "1020"]
            })
        );
    }

    #[pg_test]
    fn ruby_language_reloads_cached_function_after_replace() {
        reset_function("public.ruby_cached_replace(text)");
        Spi::run(
            r#"
            CREATE FUNCTION public.ruby_cached_replace(name text)
            RETURNS text
            LANGUAGE ruby
            AS $ruby$
              def call(name:)
                name.upcase
              end
            $ruby$;
            "#,
        )
        .unwrap();

        let first = Spi::get_one::<String>("SELECT public.ruby_cached_replace('Ada')")
            .unwrap()
            .expect("ruby_cached_replace should return a value");
        assert_eq!(first, "ADA");

        Spi::run(
            r#"
            CREATE OR REPLACE FUNCTION public.ruby_cached_replace(name text)
            RETURNS text
            LANGUAGE ruby
            AS $ruby$
              def call(name:)
                name.reverse
              end
            $ruby$;
            "#,
        )
        .unwrap();

        let second = Spi::get_one::<String>("SELECT public.ruby_cached_replace('Ada')")
            .unwrap()
            .expect("ruby_cached_replace should return a value after replace");
        assert_eq!(second, "adA");
    }

    #[pg_test]
    fn ruby_language_handles_drop_recreate_cache() {
        reset_function("public.ruby_cached_recreate(text)");
        Spi::run(
            r#"
            CREATE FUNCTION public.ruby_cached_recreate(name text)
            RETURNS text
            LANGUAGE ruby
            AS $ruby$
              def call(name:)
                "first:#{name}"
              end
            $ruby$;
            "#,
        )
        .unwrap();

        let first = Spi::get_one::<String>("SELECT public.ruby_cached_recreate('Ada')")
            .unwrap()
            .expect("ruby_cached_recreate should return a value");
        assert_eq!(first, "first:Ada");

        reset_function("public.ruby_cached_recreate(text)");
        Spi::run(
            r#"
            CREATE FUNCTION public.ruby_cached_recreate(name text)
            RETURNS text
            LANGUAGE ruby
            AS $ruby$
              def call(name:)
                "second:#{name}"
              end
            $ruby$;
            "#,
        )
        .unwrap();

        let second = Spi::get_one::<String>("SELECT public.ruby_cached_recreate('Ada')")
            .unwrap()
            .expect("ruby_cached_recreate should return a value after recreate");
        assert_eq!(second, "second:Ada");
    }

    #[pg_test]
    fn ruby_language_preserves_planner_declarations() {
        reset_function("public.ruby_planner_contract(integer)");
        Spi::run(
            r#"
            CREATE FUNCTION public.ruby_planner_contract(limit_count integer)
            RETURNS SETOF integer
            LANGUAGE ruby
            STABLE
            STRICT
            PARALLEL UNSAFE
            COST 23
            ROWS 7
            AS $ruby$
              def call(limit_count:)
                1.upto(limit_count) { |value| yield value }
                nil
              end
            $ruby$;
            "#,
        )
        .unwrap();

        let planner_metadata = Spi::get_one::<pgrx::JsonB>(
            r#"
            SELECT jsonb_build_object(
              'strict', p.proisstrict,
              'volatility', CASE p.provolatile
                WHEN 'i' THEN 'immutable'
                WHEN 's' THEN 'stable'
                ELSE 'volatile'
              END,
              'parallel', CASE p.proparallel
                WHEN 's' THEN 'safe'
                WHEN 'r' THEN 'restricted'
                ELSE 'unsafe'
              END,
              'cost', p.procost,
              'rows', p.prorows
            )
            FROM pg_proc AS p
            WHERE p.oid = 'public.ruby_planner_contract(integer)'::regprocedure
            "#,
        )
        .unwrap()
        .expect("planner metadata should return a value");
        let returned_rows =
            Spi::get_one::<String>("SELECT array_agg(value ORDER BY value)::text FROM public.ruby_planner_contract(3) AS result(value)")
                .unwrap()
                .expect("ruby_planner_contract should return rows");

        assert_eq!(
            planner_metadata.0,
            serde_json::json!({
                "strict": true,
                "volatility": "stable",
                "parallel": "unsafe",
                "cost": 23,
                "rows": 7
            })
        );
        assert_eq!(returned_rows, "{1,2,3}");
    }

    #[pg_test(
        error = "LANGUAGE ruby functions must be declared PARALLEL UNSAFE; embedded Ruby has not been hardened for PARALLEL SAFE or PARALLEL RESTRICTED execution"
    )]
    fn ruby_language_rejects_parallel_safe_declarations() {
        reset_function("public.ruby_parallel_safe(integer)");
        Spi::run(
            r#"
            CREATE FUNCTION public.ruby_parallel_safe(value integer)
            RETURNS integer
            LANGUAGE ruby
            PARALLEL SAFE
            AS $ruby$
              def call(value:)
                value + 1
              end
            $ruby$;
            "#,
        )
        .unwrap();
    }

    #[pg_test]
    fn ruby_language_supports_structured_call_methods() {
        reset_function("public.ruby_structured_greet(text, boolean)");
        Spi::run(
            r##"
            CREATE FUNCTION public.ruby_structured_greet(name text, excited boolean)
            RETURNS text
            LANGUAGE ruby
            AS $ruby$
              PREFIX = "hello".freeze

              def decorate(message, excited:)
                excited ? "#{message}!" : message
              end

              def call(name:, excited:)
                decorate("#{PREFIX} #{name} via #{args["name"]}/#{argv[0]}", excited: excited)
              end
            $ruby$;
            "##,
        )
        .unwrap();

        let result = Spi::get_one::<String>("SELECT public.ruby_structured_greet('Ada', true)")
            .unwrap()
            .expect("ruby_structured_greet should return a value");

        assert_eq!(result, "hello Ada via Ada/Ada!");
    }

    #[pg_test]
    fn ruby_language_supports_nested_modules_and_constants() {
        reset_function("public.ruby_module_greet(text)");
        Spi::run(
            r##"
            CREATE FUNCTION public.ruby_module_greet(name text)
            RETURNS text
            LANGUAGE ruby
            AS $ruby$
              module Formatting
                SUFFIX = "!".freeze

                def self.decorate(name)
                  "#{name.reverse}#{SUFFIX}"
                end
              end

              def call(name:)
                Formatting.decorate(name)
              end
            $ruby$;
            "##,
        )
        .unwrap();

        let result = Spi::get_one::<String>("SELECT public.ruby_module_greet('Ada')")
            .unwrap()
            .expect("ruby_module_greet should return a value");

        assert_eq!(result, "adA!");
    }

    #[pg_test]
    fn ruby_language_allows_curated_require_paths() {
        reset_function("public.ruby_require_helper()");

        let helper_dir = test_asset_dir("allowed_require_helper");
        write_file(
            &helper_dir.join("postr_test_helper.rb"),
            r#"
module PostrTestHelper
  def self.message(name)
    "helper says hi to #{name}"
  end
end
"#,
        );

        Spi::run(&format!(
            "SET LOCAL postr.extra_load_paths = {}",
            sql_literal(helper_dir.to_string_lossy().as_ref())
        ))
        .unwrap();
        Spi::run("SET LOCAL postr.allowed_requires = 'postr_test_helper'").unwrap();

        Spi::run(
            r#"
            CREATE FUNCTION public.ruby_require_helper()
            RETURNS text
            LANGUAGE ruby
            AS $ruby$
              require "postr_test_helper"

              def call
                PostrTestHelper.message("Ada")
              end
            $ruby$;
            "#,
        )
        .unwrap();

        let result = Spi::get_one::<String>("SELECT public.ruby_require_helper()")
            .unwrap()
            .expect("ruby_require_helper should return a value");

        assert_eq!(result, "helper says hi to Ada");
    }

    #[pg_test(error = "postr blocked require \"blocked_helper\"; add it to postr.allowed_requires")]
    fn ruby_language_blocks_unapproved_require() {
        reset_function("public.ruby_blocked_require()");

        let helper_dir = test_asset_dir("blocked_require_helper");
        write_file(
            &helper_dir.join("blocked_helper.rb"),
            "module BlockedHelper; end\n",
        );

        Spi::run(&format!(
            "SET LOCAL postr.extra_load_paths = {}",
            sql_literal(helper_dir.to_string_lossy().as_ref())
        ))
        .unwrap();

        Spi::run(
            r#"
            CREATE FUNCTION public.ruby_blocked_require()
            RETURNS text
            LANGUAGE ruby
            AS $ruby$
              require "blocked_helper"

              def call
                "unreachable"
              end
            $ruby$;
            "#,
        )
        .unwrap();
    }

    #[pg_test]
    fn ruby_language_supports_curated_vendored_gems() {
        reset_function("public.ruby_gem_helper(text)");

        let gem_home = test_asset_dir("vendored_gem_home");
        let gem_root = gem_home.join("gems").join("postr_echo-0.1.0");
        write_file(
            &gem_home
                .join("specifications")
                .join("postr_echo-0.1.0.gemspec"),
            r#"
Gem::Specification.new do |spec|
  spec.name = "postr_echo"
  spec.version = "0.1.0"
  spec.summary = "postr test gem"
  spec.author = "postr"
  spec.files = ["lib/postr_echo.rb"]
  spec.require_paths = ["lib"]
end
"#,
        );
        write_file(
            &gem_root.join("lib").join("postr_echo.rb"),
            r#"
module PostrEcho
  def self.call(name)
    "gem says hi to #{name}"
  end
end
"#,
        );

        Spi::run(&format!(
            "SET LOCAL postr.gem_home = {}",
            sql_literal(gem_home.to_string_lossy().as_ref())
        ))
        .unwrap();
        Spi::run("SET LOCAL postr.allowed_gems = 'postr_echo'").unwrap();
        Spi::run("SET LOCAL postr.allowed_requires = 'postr_echo'").unwrap();

        Spi::run(
            r#"
            CREATE FUNCTION public.ruby_gem_helper(name text)
            RETURNS text
            LANGUAGE ruby
            AS $ruby$
              require "postr_echo"

              def call(name:)
                PostrEcho.call(name)
              end
            $ruby$;
            "#,
        )
        .unwrap();

        let result = Spi::get_one::<String>("SELECT public.ruby_gem_helper('Ada')")
            .unwrap()
            .expect("ruby_gem_helper should return a value");

        assert_eq!(result, "gem says hi to Ada");
    }

    #[pg_test]
    fn ruby_language_exposes_parameterized_postr_query_helpers() {
        reset_function("public.ruby_postr_prelude()");
        Spi::run(
            r##"
            CREATE FUNCTION public.ruby_postr_prelude()
            RETURNS jsonb
            LANGUAGE ruby
            AS $ruby$
              def call
                Postr.exec("CREATE TEMP TABLE IF NOT EXISTS postr_people(name text, age integer, born_on date, identifier uuid)")
                Postr.exec("TRUNCATE postr_people")
                ada_id = "00000000-0000-0000-0000-000000000001"

                inserted = Postr.exec(
                  "INSERT INTO postr_people(name, age, born_on, identifier) VALUES ($1, $2, $3, $4)",
                  "Ada",
                  37,
                  Date.new(1815, 12, 10),
                  Postr.param(ada_id.upcase.delete("-"), "uuid")
                )
                inserted += Postr.exec(
                  "INSERT INTO postr_people(name, age, born_on, identifier) VALUES ($1, $2, $3, $4)",
                  "Grace",
                  45,
                  Date.new(1906, 12, 9),
                  Postr::Uuid.new("00000000-0000-0000-0000-000000000002")
                )

                yielded = []
                block_result = Postr.select(
                  "SELECT name, age FROM postr_people WHERE name = ANY($1) ORDER BY age",
                  ["Ada", "Grace"]
                ) do |row|
                  yielded << [row["name"], row["age"]]
                end

                {
                  inserted: inserted,
                  block_result_nil: block_result.nil?,
                  first: Postr.first(
                    "SELECT name, age FROM postr_people WHERE identifier = $1",
                    Postr.param(ada_id, "uuid")
                  ),
                  missing: Postr.first(
                    "SELECT name, age FROM postr_people WHERE name = $1",
                    "nobody"
                  ),
                  value: Postr.value(
                    "SELECT born_on FROM postr_people WHERE name = $1",
                    "Ada"
                  ).to_s,
                  empty_cardinality: Postr.value(
                    "SELECT cardinality($1)",
                    Postr.param([], "integer[]")
                  ),
                  rows: Postr.select(
                    "SELECT name, age FROM postr_people WHERE age >= $1 ORDER BY age",
                    37
                  ),
                  yielded: yielded,
                  quoted: Postr.quote_ident("Needs Space")
                }
              end
            $ruby$;
            "##,
        )
        .unwrap();

        let result = Spi::get_one::<pgrx::JsonB>("SELECT public.ruby_postr_prelude()")
            .unwrap()
            .expect("ruby_postr_prelude should return a value");

        assert_eq!(
            result.0,
            serde_json::json!({
                "inserted": 2,
                "block_result_nil": true,
                "first": {"name": "Ada", "age": 37},
                "missing": null,
                "value": "1815-12-10",
                "empty_cardinality": 0,
                "rows": [
                    {"name": "Ada", "age": 37},
                    {"name": "Grace", "age": 45}
                ],
                "yielded": [["Ada", 37], ["Grace", 45]],
                "quoted": "\"Needs Space\""
            })
        );
    }

    #[pg_test]
    fn ruby_language_guides_ambiguous_postr_query_params() {
        reset_function("public.ruby_postr_param_guidance()");
        Spi::run(
            r##"
            CREATE FUNCTION public.ruby_postr_param_guidance()
            RETURNS text
            LANGUAGE ruby
            AS $ruby$
              def call
                Postr.value("SELECT cardinality($1)", [])
              rescue => error
                error.message
              end
            $ruby$;
            "##,
        )
        .unwrap();

        let result = Spi::get_one::<String>("SELECT public.ruby_postr_param_guidance()")
            .unwrap()
            .expect("ruby_postr_param_guidance should return a value");

        assert_eq!(
            result,
            "Postr SQL parameter $1 is an empty array with no inferrable SQL element type; use Postr.param(value, \"type[]\")"
        );
    }

    #[pg_test]
    fn ruby_language_exposes_postr_transaction() {
        reset_function("public.ruby_postr_transaction()");
        Spi::run(
            r##"
            CREATE FUNCTION public.ruby_postr_transaction()
            RETURNS jsonb
            LANGUAGE ruby
            AS $ruby$
              def call
                Postr.exec("CREATE TEMP TABLE IF NOT EXISTS postr_tx_log(value text)")
                Postr.exec("TRUNCATE postr_tx_log")
                Postr.exec("INSERT INTO postr_tx_log(value) VALUES ('outer')")

                rolled_back = nil
                begin
                  Postr.transaction do
                    Postr.exec("INSERT INTO postr_tx_log(value) VALUES ('inner')")
                    raise "boom"
                  end
                rescue => error
                  rolled_back = error.message
                end

                committed = Postr.transaction do
                  Postr.exec("INSERT INTO postr_tx_log(value) VALUES ('committed')")
                  "done"
                end

                {
                  rolled_back: rolled_back,
                  committed: committed,
                  rows: Postr.select("SELECT value FROM postr_tx_log ORDER BY value")
                    .map { |row| row["value"] }
                }
              end
            $ruby$;
            "##,
        )
        .unwrap();

        let result = Spi::get_one::<pgrx::JsonB>("SELECT public.ruby_postr_transaction()")
            .unwrap()
            .expect("ruby_postr_transaction should return a value");

        assert_eq!(
            result.0,
            serde_json::json!({
                "rolled_back": "boom",
                "committed": "done",
                "rows": ["committed", "outer"]
            })
        );
    }

    #[pg_test]
    fn ruby_language_supports_before_row_triggers() {
        reset_function("public.ruby_fill_slug()");
        Spi::run(
            r##"
            CREATE TEMP TABLE postr_trigger_people(name text, slug text, touched text);

            CREATE FUNCTION public.ruby_fill_slug()
            RETURNS trigger
            LANGUAGE ruby
            AS $ruby$
              def call(trigger:, new:)
                raise "unexpected trigger context" unless trigger.before? && trigger.insert? && trigger.row?

                new["slug"] = "#{new["name"].downcase}-#{trigger.argv[0]}"
                new["touched"] = "#{trigger.level}-#{trigger.op}-#{trigger.argv[0]}"
                new
              end
            $ruby$;

            CREATE TRIGGER ruby_fill_slug
            BEFORE INSERT ON postr_trigger_people
            FOR EACH ROW
            EXECUTE PROCEDURE public.ruby_fill_slug('friend');
            "##,
        )
        .unwrap();

        let result = Spi::get_two::<String, String>(
            "INSERT INTO postr_trigger_people(name) VALUES ('Ada') RETURNING slug, touched",
        )
        .unwrap();

        assert_eq!(
            result,
            (
                Some(String::from("ada-friend")),
                Some(String::from("ROW-INSERT-friend"))
            )
        );
    }

    #[pg_test]
    fn ruby_language_supports_row_skip_triggers() {
        reset_function("public.ruby_skip_delete()");
        Spi::run(
            r##"
            CREATE TEMP TABLE postr_trigger_delete(name text);
            INSERT INTO postr_trigger_delete(name) VALUES ('Ada'), ('Grace');

            CREATE FUNCTION public.ruby_skip_delete()
            RETURNS trigger
            LANGUAGE ruby
            AS $ruby$
              def call(trigger:, old:)
                return :skip if trigger.before? && trigger.delete? && old["name"] == "Ada"

                old
              end
            $ruby$;

            CREATE TRIGGER ruby_skip_delete
            BEFORE DELETE ON postr_trigger_delete
            FOR EACH ROW
            EXECUTE PROCEDURE public.ruby_skip_delete();
            "##,
        )
        .unwrap();

        let skipped = Spi::get_one::<i64>(
            "WITH deleted AS (DELETE FROM postr_trigger_delete WHERE name = 'Ada' RETURNING 1) SELECT count(*) FROM deleted",
        )
        .unwrap()
        .expect("skipped delete should return a row count");
        let deleted = Spi::get_one::<i64>(
            "WITH deleted AS (DELETE FROM postr_trigger_delete WHERE name = 'Grace' RETURNING 1) SELECT count(*) FROM deleted",
        )
        .unwrap()
        .expect("permitted delete should return a row count");

        assert_eq!(skipped, 0);
        assert_eq!(deleted, 1);
    }

    #[pg_test]
    fn ruby_language_supports_statement_triggers() {
        reset_function("public.ruby_statement_audit()");
        Spi::run(
            r##"
            CREATE TEMP TABLE postr_trigger_source(id integer);
            CREATE TEMP TABLE postr_trigger_audit(message text);

            CREATE FUNCTION public.ruby_statement_audit()
            RETURNS trigger
            LANGUAGE ruby
            AS $ruby$
              def call(trigger:)
                raise "unexpected trigger context" unless trigger.after? && trigger.insert? && trigger.statement?

                Postr.exec("INSERT INTO postr_trigger_audit(message) VALUES ('#{trigger.level}-#{trigger.op}')")
                nil
              end
            $ruby$;

            CREATE TRIGGER ruby_statement_audit
            AFTER INSERT ON postr_trigger_source
            FOR EACH STATEMENT
            EXECUTE PROCEDURE public.ruby_statement_audit();

            INSERT INTO postr_trigger_source(id) VALUES (1), (2);
            "##,
        )
        .unwrap();

        let message = Spi::get_one::<String>("SELECT message FROM postr_trigger_audit")
            .unwrap()
            .expect("statement trigger should record one audit row");

        assert_eq!(message, "STATEMENT-INSERT");
    }

    #[pg_test]
    fn ruby_language_supports_do_blocks() {
        Spi::run("CREATE TEMP TABLE IF NOT EXISTS postr_do_log(value text)").unwrap();
        Spi::run("TRUNCATE postr_do_log").unwrap();

        Spi::run(
            r#"
            DO $ruby$
              Postr.exec("INSERT INTO postr_do_log(value) VALUES ('inline ruby')")
              Postr.notice("ruby inline block executed")
            $ruby$ LANGUAGE ruby;
            "#,
        )
        .unwrap();

        let result = Spi::get_one::<String>("SELECT value FROM postr_do_log")
            .unwrap()
            .expect("DO LANGUAGE ruby should write one row");

        assert_eq!(result, "inline ruby");
    }

    #[pg_test]
    fn ruby_language_supports_setof_iterable_returns() {
        reset_function("public.ruby_series(integer)");
        Spi::run(
            r#"
            CREATE FUNCTION public.ruby_series(limit_count integer)
            RETURNS SETOF integer
            LANGUAGE ruby
            AS $ruby$
              def call(limit_count:)
                1.upto(limit_count).to_a
              end
            $ruby$;
            "#,
        )
        .unwrap();

        let result = Spi::get_one::<String>(
            r#"
            SELECT string_agg(value::text, ',' ORDER BY value)
            FROM public.ruby_series(3) AS rows(value)
            "#,
        )
        .unwrap()
        .expect("ruby_series should return three rows");

        assert_eq!(result, "1,2,3");
    }

    #[pg_test]
    fn ruby_language_supports_setof_yield_returns() {
        reset_function("public.ruby_yield_lines(text)");
        Spi::run(
            r##"
            CREATE FUNCTION public.ruby_yield_lines(prefix text)
            RETURNS SETOF text
            LANGUAGE ruby
            AS $ruby$
              def call(prefix:)
                1.upto(3) { |value| yield "#{prefix}-#{value}" }
                nil
              end
            $ruby$;
            "##,
        )
        .unwrap();

        let result = Spi::get_one::<String>(
            r#"
            SELECT string_agg(value, ',' ORDER BY value)
            FROM public.ruby_yield_lines('row') AS rows(value)
            "#,
        )
        .unwrap()
        .expect("ruby_yield_lines should return three rows");

        assert_eq!(result, "row-1,row-2,row-3");
    }

    #[pg_test]
    fn ruby_language_supports_setof_composite_returns() {
        Spi::run("DROP TYPE IF EXISTS public.postr_person CASCADE").unwrap();
        reset_function("public.ruby_people()");
        Spi::run(
            r#"
            CREATE TYPE public.postr_person AS (
              name text,
              age integer
            );

            CREATE FUNCTION public.ruby_people()
            RETURNS SETOF public.postr_person
            LANGUAGE ruby
            AS $ruby$
              def call
                [
                  { name: "Ada", age: 37 },
                  { "name" => "Grace", "age" => 45 }
                ]
              end
            $ruby$;
            "#,
        )
        .unwrap();

        let result = Spi::get_one::<String>(
            r#"
            SELECT string_agg(name || ':' || age::text, ',' ORDER BY age)
            FROM public.ruby_people()
            "#,
        )
        .unwrap()
        .expect("ruby_people should return composite rows");

        assert_eq!(result, "Ada:37,Grace:45");
    }

    #[pg_test]
    fn ruby_language_supports_array_returns() {
        reset_function("public.ruby_native_matrix()");
        Spi::run(
            r#"
            CREATE FUNCTION public.ruby_native_matrix()
            RETURNS integer[]
            LANGUAGE ruby
            AS $ruby$
              def call
                [[1, 2], [3, nil]]
              end
            $ruby$;
            "#,
        )
        .unwrap();

        let result = Spi::get_two::<String, pgrx::JsonB>(
            r#"
            SELECT
              array_dims(public.ruby_native_matrix()),
              to_jsonb(public.ruby_native_matrix())
            "#,
        )
        .unwrap();

        assert_eq!(result.0, Some(String::from("[1:2][1:2]")));
        assert_eq!(
            result
                .1
                .expect("ruby_native_matrix should return a value")
                .0,
            serde_json::json!([[1, 2], [3, serde_json::Value::Null]])
        );
    }

    #[pg_test]
    fn ruby_language_supports_composite_returns() {
        Spi::run("DROP TYPE IF EXISTS public.postr_profile_output CASCADE").unwrap();
        reset_function("public.ruby_profile()");
        Spi::run(
            r#"
            CREATE TYPE public.postr_profile_output AS (
              name text,
              aliases text[],
              age integer
            );

            CREATE FUNCTION public.ruby_profile()
            RETURNS public.postr_profile_output
            LANGUAGE ruby
            AS $ruby$
              def call
                { name: "Ada", aliases: ["compiler", nil], age: 37 }
              end
            $ruby$;
            "#,
        )
        .unwrap();

        let result = Spi::get_one::<pgrx::JsonB>("SELECT to_jsonb(public.ruby_profile())")
            .unwrap()
            .expect("ruby_profile should return a value");

        assert_eq!(
            result.0,
            serde_json::json!({
                "name": "Ada",
                "aliases": ["compiler", serde_json::Value::Null],
                "age": 37
            })
        );
    }

    #[pg_test(error = "LANGUAGE ruby expected `def call(...)` on the function body")]
    fn ruby_language_rejects_functions_without_call_methods() {
        reset_function("public.ruby_missing_call(text)");

        Spi::run(
            r#"
            CREATE FUNCTION public.ruby_missing_call(name text)
            RETURNS text
            LANGUAGE ruby
            AS $ruby$
              name.upcase
            $ruby$;
            "#,
        )
        .unwrap();
    }

    #[pg_test]
    fn ruby_language_supports_setof_array_returns() {
        reset_function("public.ruby_array_rows()");

        Spi::run(
            r#"
            CREATE FUNCTION public.ruby_array_rows()
            RETURNS SETOF integer[]
            LANGUAGE ruby
            AS $ruby$
              def call
                [[1, 2], [3, nil]]
              end
            $ruby$;
            "#,
        )
        .unwrap();

        let result = Spi::get_one::<pgrx::JsonB>(
            r#"
            SELECT to_jsonb(array_agg(value ORDER BY ordinal))
            FROM (
              SELECT row_number() OVER () AS ordinal, value
              FROM public.ruby_array_rows() AS rows(value)
            ) ordered_rows
            "#,
        )
        .unwrap()
        .expect("ruby_array_rows should return array rows");

        assert_eq!(
            result.0,
            serde_json::json!([[1, 2], [3, serde_json::Value::Null]])
        );
    }

    #[pg_test]
    fn ruby_language_maps_arrays_of_composites() {
        Spi::run("DROP TYPE IF EXISTS public.postr_person_list_input CASCADE").unwrap();
        reset_function("public.ruby_people_list(public.postr_person_list_input[])");

        Spi::run(
            r#"
            CREATE TYPE public.postr_person_list_input AS (
              name text,
              age integer
            );

            CREATE FUNCTION public.ruby_people_list(people public.postr_person_list_input[])
            RETURNS jsonb
            LANGUAGE ruby
            AS $ruby$
              def call(people:)
                {
                  classes: people.map { |person| person.class.name },
                  names: people.map { |person| person["name"] },
                  ages: people.map { |person| person["age"] }
                }
              end
            $ruby$;
            "#,
        )
        .unwrap();

        let result = Spi::get_one::<pgrx::JsonB>(
            r#"
            SELECT public.ruby_people_list(
              ARRAY[
                ROW('Ada', 37)::public.postr_person_list_input,
                ROW('Grace', 45)::public.postr_person_list_input
              ]
            )
            "#,
        )
        .unwrap()
        .expect("ruby_people_list should return a value");

        assert_eq!(
            result.0,
            serde_json::json!({
                "classes": ["Hash", "Hash"],
                "names": ["Ada", "Grace"],
                "ages": [37, 45]
            })
        );
    }

    #[pg_test]
    fn ruby_language_supports_array_of_composite_returns() {
        Spi::run("DROP TYPE IF EXISTS public.postr_person_list_output CASCADE").unwrap();
        reset_function("public.ruby_people_array()");

        Spi::run(
            r#"
            CREATE TYPE public.postr_person_list_output AS (
              name text,
              age integer
            );

            CREATE FUNCTION public.ruby_people_array()
            RETURNS public.postr_person_list_output[]
            LANGUAGE ruby
            AS $ruby$
              def call
                [
                  { name: "Ada", age: 37 },
                  { "name" => "Grace", "age" => 45 }
                ]
              end
            $ruby$;
            "#,
        )
        .unwrap();

        let result = Spi::get_one::<pgrx::JsonB>("SELECT to_jsonb(public.ruby_people_array())")
            .unwrap()
            .expect("ruby_people_array should return a value");

        assert_eq!(
            result.0,
            serde_json::json!([
                { "name": "Ada", "age": 37 },
                { "name": "Grace", "age": 45 }
            ])
        );
    }

    #[pg_test]
    fn language_ruby_should_support_out_parameters() {
        reset_function("public.ruby_out_double(integer)");

        Spi::run(
            r#"
            CREATE FUNCTION public.ruby_out_double(value integer, OUT doubled integer)
            LANGUAGE ruby
            AS $ruby$
              def call(value:)
                value * 2
              end
            $ruby$;
            "#,
        )
        .unwrap();

        let result = Spi::get_one::<i32>("SELECT public.ruby_out_double(21)")
            .unwrap()
            .expect("ruby_out_double should return a value");

        assert_eq!(result, 42);
    }

    #[pg_test]
    fn language_ruby_should_support_inout_parameters() {
        reset_function("public.ruby_inout_increment(integer)");

        Spi::run(
            r#"
            CREATE FUNCTION public.ruby_inout_increment(INOUT value integer)
            LANGUAGE ruby
            AS $ruby$
              def call(value:)
                value + 1
              end
            $ruby$;
            "#,
        )
        .unwrap();

        let result = Spi::get_one::<i32>("SELECT public.ruby_inout_increment(41)")
            .unwrap()
            .expect("ruby_inout_increment should return a value");

        assert_eq!(result, 42);
    }

    #[pg_test]
    fn language_ruby_should_support_table_signatures() {
        reset_function("public.ruby_table_people(integer)");

        Spi::run(
            r#"
            CREATE FUNCTION public.ruby_table_people(limit_count integer)
            RETURNS TABLE(name text, age integer)
            LANGUAGE ruby
            AS $ruby$
              def call(limit_count:)
                [
                  { name: "Ada", age: 37 },
                  { name: "Grace", age: 45 },
                  { name: "Matz", age: 60 }
                ].first(limit_count)
              end
            $ruby$;
            "#,
        )
        .unwrap();

        let result = Spi::get_one::<pgrx::JsonB>(
            r#"
            SELECT jsonb_agg(to_jsonb(person) ORDER BY person.age)
            FROM public.ruby_table_people(2) AS person
            "#,
        )
        .unwrap()
        .expect("ruby_table_people should return values");

        assert_eq!(
            result.0,
            serde_json::json!([
                { "name": "Ada", "age": 37 },
                { "name": "Grace", "age": 45 }
            ])
        );
    }

    #[pg_test]
    fn language_ruby_should_support_variadic_arguments() {
        reset_function("public.ruby_variadic_words(text, VARIADIC text[])");

        Spi::run(
            r#"
            CREATE FUNCTION public.ruby_variadic_words(prefix text, VARIADIC words text[])
            RETURNS jsonb
            LANGUAGE ruby
            AS $ruby$
              def call(prefix:, words:)
                {
                  prefix: prefix,
                  words_class: words.class.name,
                  size: words.length,
                  words: words,
                  joined: words.join("|")
                }
              end
            $ruby$;
            "#,
        )
        .unwrap();

        let inline_variadic = Spi::get_one::<pgrx::JsonB>(
            r#"
            SELECT public.ruby_variadic_words('hello', 'Ada', 'Grace')
            "#,
        )
        .unwrap()
        .expect("ruby_variadic_words should return a value for inline variadic calls");

        assert_eq!(
            inline_variadic.0,
            serde_json::json!({
                "prefix": "hello",
                "words_class": "Array",
                "size": 2,
                "words": ["Ada", "Grace"],
                "joined": "Ada|Grace"
            })
        );

        let packed_variadic = Spi::get_one::<pgrx::JsonB>(
            r#"
            SELECT public.ruby_variadic_words(
              'ruby',
              VARIADIC ARRAY['Matz', 'Rails']::text[]
            )
            "#,
        )
        .unwrap()
        .expect("ruby_variadic_words should return a value for packed variadic calls");

        assert_eq!(
            packed_variadic.0,
            serde_json::json!({
                "prefix": "ruby",
                "words_class": "Array",
                "size": 2,
                "words": ["Matz", "Rails"],
                "joined": "Matz|Rails"
            })
        );
    }

    #[pg_test]
    fn language_ruby_should_return_record_with_column_definition_list() {
        reset_function("public.ruby_record_return()");

        Spi::run(
            r#"
            CREATE FUNCTION public.ruby_record_return()
            RETURNS record
            LANGUAGE ruby
            AS $ruby$
              def call
                { name: "Ada", age: 37 }
              end
            $ruby$;
            "#,
        )
        .unwrap();

        let result = Spi::get_one::<pgrx::JsonB>(
            r#"
            SELECT to_jsonb(row_value)
            FROM public.ruby_record_return() AS row_value(name text, age integer)
            "#,
        )
        .unwrap()
        .expect("ruby_record_return should return a value");

        assert_eq!(result.0, serde_json::json!({ "name": "Ada", "age": 37 }));
    }

    #[pg_test(
        error = "LANGUAGE ruby functions returning record require a concrete row shape at the call site; call them in FROM ... AS alias(col type, ...) or cast to a named composite type"
    )]
    fn language_ruby_should_explain_record_calls_without_row_shape() {
        reset_function("public.ruby_record_without_shape()");

        Spi::run(
            r#"
            CREATE FUNCTION public.ruby_record_without_shape()
            RETURNS record
            LANGUAGE ruby
            AS $ruby$
              def call
                { name: "Ada", age: 37 }
              end
            $ruby$;
            "#,
        )
        .unwrap();

        Spi::run("SELECT public.ruby_record_without_shape()").unwrap();
    }

    #[pg_test]
    fn language_ruby_should_return_setof_record_rows() {
        reset_function("public.ruby_record_rows()");

        Spi::run(
            r#"
            CREATE FUNCTION public.ruby_record_rows()
            RETURNS SETOF record
            LANGUAGE ruby
            AS $ruby$
              def call
                [
                  { name: "Ada", age: 37 },
                  { "name" => "Grace", "age" => 45 }
                ]
              end
            $ruby$;
            "#,
        )
        .unwrap();

        let result = Spi::get_one::<pgrx::JsonB>(
            r#"
            SELECT jsonb_agg(to_jsonb(row_value) ORDER BY row_value.age)
            FROM public.ruby_record_rows() AS row_value(name text, age integer)
            "#,
        )
        .unwrap()
        .expect("ruby_record_rows should return values");

        assert_eq!(
            result.0,
            serde_json::json!([
                { "name": "Ada", "age": 37 },
                { "name": "Grace", "age": 45 }
            ])
        );
    }

    #[pg_test]
    fn language_ruby_should_accept_record_arguments() {
        Spi::run("DROP TYPE IF EXISTS public.postr_record_input CASCADE").unwrap();
        reset_function("public.ruby_record_arg(record)");

        Spi::run(
            r#"
            CREATE TYPE public.postr_record_input AS (
              name text,
              age integer
            );

            CREATE FUNCTION public.ruby_record_arg(value record)
            RETURNS jsonb
            LANGUAGE ruby
            AS $ruby$
              def call(value:)
                {
                  keys: value.keys.sort,
                  name: value["name"],
                  age: value["age"],
                  f1: value["f1"],
                  f2: value["f2"]
                }
              end
            $ruby$;
            "#,
        )
        .unwrap();

        let named_result = Spi::get_one::<pgrx::JsonB>(
            r#"
            SELECT public.ruby_record_arg(
              ROW('Ada', 37)::public.postr_record_input
            )
            "#,
        )
        .unwrap()
        .expect("ruby_record_arg should return a value for named record input");

        assert_eq!(
            named_result.0,
            serde_json::json!({
                "keys": ["age", "name"],
                "name": "Ada",
                "age": 37,
                "f1": null,
                "f2": null
            })
        );

        let anonymous_result = Spi::get_one::<pgrx::JsonB>(
            r#"
            SELECT public.ruby_record_arg(ROW('Grace', 45))
            "#,
        )
        .unwrap()
        .expect("ruby_record_arg should return a value for anonymous record input");

        assert_eq!(
            anonymous_result.0,
            serde_json::json!({
                "keys": ["f1", "f2"],
                "name": null,
                "age": null,
                "f1": "Grace",
                "f2": 45
            })
        );
    }

    #[pg_test(
        error = "LANGUAGE ruby does not support polymorphic pseudotype anyelement in argument position; use a concrete SQL type"
    )]
    fn ruby_language_rejects_polymorphic_arguments_explicitly() {
        reset_function("public.ruby_anyelement_arg(anyelement)");

        Spi::run(
            r#"
            CREATE FUNCTION public.ruby_anyelement_arg(value anyelement)
            RETURNS text
            LANGUAGE ruby
            AS $ruby$
              def call(value:)
                value.to_s
              end
            $ruby$;
            "#,
        )
        .unwrap();
    }

    #[pg_test(error = "LANGUAGE ruby does not support pseudotype cstring in return position")]
    fn ruby_language_rejects_cstring_returns_explicitly() {
        reset_function("public.ruby_cstring_return()");

        Spi::run(
            r#"
            CREATE FUNCTION public.ruby_cstring_return()
            RETURNS cstring
            LANGUAGE ruby
            AS $ruby$
              def call
                nil
              end
            $ruby$;
            "#,
        )
        .unwrap();
    }

    #[pg_test(
        error = "LANGUAGE ruby does not support record output columns yet; use a named composite type"
    )]
    fn ruby_language_rejects_record_output_columns_explicitly() {
        reset_function("public.ruby_record_out()");

        Spi::run(
            r#"
            CREATE FUNCTION public.ruby_record_out(OUT nested record)
            LANGUAGE ruby
            AS $ruby$
              def call
                { nested: { name: "Ada" } }
              end
            $ruby$;
            "#,
        )
        .unwrap();
    }
}
