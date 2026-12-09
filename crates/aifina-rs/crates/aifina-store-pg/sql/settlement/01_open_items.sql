-- Settlement open items: FIFO partial index, book-scoped uniqueness, composite FK from fin_journal_line,
-- privilege hardening (only trigger updates balances/status), and initial-balance guard.

CREATE UNIQUE INDEX IF NOT EXISTS fin_open_item_org_book_id_uq
    ON public.fin_open_item (org_id, book_code, id);

CREATE INDEX IF NOT EXISTS fin_open_item_active_fifo_idx
    ON public.fin_open_item (org_id, book_code, party_id, contract_id, item_kind, economic_date, id)
    WHERE status = 'OPEN';

-- Balances of one counterparty/contract. Created here as well because `fin_journal_line` predates
-- settlement, so upgraded databases never see the generated table DDL.
CREATE INDEX IF NOT EXISTS fin_journal_line_party_contract_idx
    ON public.fin_journal_line (org_id, party_id, contract_id, entry_id)
    WHERE party_id IS NOT NULL;

DO $$
BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE contype='f' AND confrelid='public.fin_open_item'::regclass
          AND pg_get_constraintdef(oid)='FOREIGN KEY (org_id, book_code, open_item_id) REFERENCES fin_open_item(org_id, book_code, id) ON DELETE RESTRICT'
          AND conrelid = 'public.fin_journal_line'::regclass
    ) THEN
        ALTER TABLE public.fin_journal_line
            ADD CONSTRAINT fk_fin_journal_line_open_item
            FOREIGN KEY (org_id, book_code, open_item_id)
            REFERENCES public.fin_open_item (org_id, book_code, id)
            ON DELETE RESTRICT;
    END IF;
END
$$;

REVOKE UPDATE, DELETE ON TABLE public.fin_open_item FROM axioma_app;
GRANT SELECT, INSERT ON TABLE public.fin_open_item TO axioma_app;
GRANT SELECT, INSERT, UPDATE ON TABLE public.fin_open_item TO axioma_ledger_guard;

CREATE OR REPLACE FUNCTION axioma.fn_guard_open_item_insert()
RETURNS TRIGGER
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
BEGIN
    IF NEW.open_amount_minor <> NEW.orig_amount_minor
       OR NEW.open_bu_base_minor <> NEW.orig_bu_base_minor
       OR NEW.open_nu_base_minor <> NEW.orig_nu_base_minor
       OR NEW.open_vat_minor <> NEW.orig_vat_minor
       OR NEW.status <> 'OPEN' THEN
        RAISE EXCEPTION 'ERR_OPEN_ITEM_INITIAL_BALANCE: new open item % must start OPEN with open == orig across all 4 measures', NEW.id
            USING ERRCODE = '23514';
    END IF;

    IF NOT EXISTS (
        SELECT 1 FROM public.fin_journal_entry e
        WHERE e.org_id = NEW.org_id AND e.id = NEW.source_entry_id AND e.book_code = NEW.book_code
    ) THEN
        RAISE EXCEPTION 'ERR_OPEN_ITEM_BOOK_MISMATCH: source entry % not found in book %', NEW.source_entry_id, NEW.book_code
            USING ERRCODE = '23514';
    END IF;

    IF NEW.vat_entry_id IS NOT NULL AND NOT EXISTS (
        SELECT 1 FROM public.fin_journal_entry e
        WHERE e.org_id = NEW.org_id AND e.id = NEW.vat_entry_id AND e.book_code = NEW.book_code
    ) THEN
        RAISE EXCEPTION 'ERR_OPEN_ITEM_BOOK_MISMATCH: vat entry % not found in book %', NEW.vat_entry_id, NEW.book_code
            USING ERRCODE = '23514';
    END IF;

    RETURN NEW;
END;
$$;
ALTER FUNCTION axioma.fn_guard_open_item_insert() OWNER TO axioma_ledger_guard;
REVOKE ALL ON FUNCTION axioma.fn_guard_open_item_insert() FROM PUBLIC;

DROP TRIGGER IF EXISTS trg_fin_open_item_init_guard ON public.fin_open_item;
CREATE TRIGGER trg_fin_open_item_init_guard
    BEFORE INSERT ON public.fin_open_item
    FOR EACH ROW EXECUTE FUNCTION axioma.fn_guard_open_item_insert();
