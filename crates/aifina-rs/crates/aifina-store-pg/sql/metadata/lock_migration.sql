SET LOCAL search_path = public, axioma, ext;
SELECT pg_advisory_xact_lock(hashtextextended('aifina.metadata.schema',0));
