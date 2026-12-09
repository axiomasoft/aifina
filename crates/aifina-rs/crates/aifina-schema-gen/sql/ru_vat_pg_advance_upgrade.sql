DO $advance$
DECLARE
    ledger oid := to_regclass('public.ru_vat_advance_ledger');
    old_name name;
    current_check boolean;
BEGIN
    IF ledger IS NULL THEN
        RETURN; -- Pre-books store. The ordinary table install follows.
    END IF;
    IF NOT EXISTS (SELECT FROM pg_class WHERE oid=ledger AND relrowsecurity AND relforcerowsecurity)
       OR NOT EXISTS (SELECT FROM pg_policy WHERE polrelid=ledger AND polname='axg_tenant'
           AND NOT polpermissive AND polcmd='*' AND polroles=ARRAY['axioma_app'::regrole::oid])
       OR (SELECT count(*) FROM pg_policy WHERE polrelid=ledger AND polpermissive
           AND polname IN ('axg_scope_select','axg_scope_insert','axg_scope_update','axg_scope_delete')
           AND polroles=ARRAY['axioma_app'::regrole::oid]) <> 4 THEN
        RAISE EXCEPTION 'Unexpected ru_vat_advance_ledger FORCE RLS catalog';
    END IF;
    old_name := (SELECT c.conname FROM pg_constraint c
      JOIN pg_attribute a ON a.attrelid=c.conrelid AND a.attname='orig_vat_minor'
      WHERE c.conrelid=ledger AND c.contype='c' AND c.conkey=ARRAY[a.attnum]
        AND c.convalidated AND c.conenforced AND pg_get_expr(c.conbin,ledger,true)='orig_vat_minor > 0');
    SELECT c.contype='c' AND c.convalidated AND c.conenforced AND
        pg_get_expr(c.conbin,ledger,true) =
        'orig_vat_minor > 0 OR orig_vat_minor = 0 AND ledger_kind = ''RECEIVED_76AV''::text AND open_item_id IS NOT NULL'
      INTO current_check FROM pg_constraint c
      WHERE c.conrelid=ledger AND c.conname='ru_vat_advance_original_check';
    IF old_name IS NULL AND current_check THEN
        RETURN;
    END IF;
    IF old_name IS NULL OR current_check IS NOT NULL THEN
        RAISE EXCEPTION 'Unexpected ru_vat_advance_ledger original VAT CHECK';
    END IF;
    EXECUTE format('ALTER TABLE public.ru_vat_advance_ledger DROP CONSTRAINT %I',old_name);
    ALTER TABLE public.ru_vat_advance_ledger ADD {} NOT VALID;
    ALTER TABLE public.ru_vat_advance_ledger VALIDATE CONSTRAINT ru_vat_advance_original_check;
END $advance$;
