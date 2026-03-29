SELECT public.postr_bench_plpgsql_json_project(
  jsonb_build_object(
    'user', jsonb_build_object('name', 'Ada Lovelace', 'role', 'analyst'),
    'tags', jsonb_build_array('ruby', 'postgres', 'bench'),
    'active', true
  )
);
