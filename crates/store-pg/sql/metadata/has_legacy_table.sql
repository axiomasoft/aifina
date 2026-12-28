SELECT EXISTS(SELECT 1 FROM pg_class WHERE oid=to_regclass('public.doc_document') AND relkind='r');
