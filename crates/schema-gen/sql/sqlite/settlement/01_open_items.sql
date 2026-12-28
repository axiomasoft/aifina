-- SQLite STRICT settlement open items: FIFO partial index, book-scoped uniqueness,
-- and initial-balance + source-book guard.

CREATE UNIQUE INDEX IF NOT EXISTS fin_open_item_org_book_id_uq
    ON fin_open_item (org_id, book_code, id);

CREATE INDEX IF NOT EXISTS fin_open_item_active_fifo_idx
    ON fin_open_item (org_id, book_code, party_id, contract_id, item_kind, economic_date, id)
    WHERE status = 'OPEN';

-- Balances of one counterparty/contract. Created here as well because `fin_journal_line` predates
-- settlement, so upgraded databases never see the generated table DDL.
CREATE INDEX IF NOT EXISTS fin_journal_line_party_contract_idx
    ON fin_journal_line (org_id, party_id, contract_id, entry_id)
    WHERE party_id IS NOT NULL;

DROP TRIGGER IF EXISTS trg_sqlite_fin_open_item_init_guard;
CREATE TRIGGER trg_sqlite_fin_open_item_init_guard
    BEFORE INSERT ON fin_open_item
    FOR EACH ROW
BEGIN
    SELECT RAISE(ABORT, 'ERR_OPEN_ITEM_INITIAL_BALANCE')
    WHERE NEW.open_amount_minor <> NEW.orig_amount_minor
       OR NEW.open_bu_base_minor <> NEW.orig_bu_base_minor
       OR NEW.open_nu_base_minor <> NEW.orig_nu_base_minor
       OR NEW.open_vat_minor <> NEW.orig_vat_minor
       OR NEW.status <> 'OPEN';

    SELECT RAISE(ABORT, 'ERR_OPEN_ITEM_BOOK_MISMATCH')
    WHERE NOT EXISTS (
        SELECT 1 FROM fin_journal_entry e
        WHERE e.org_id = NEW.org_id AND e.id = NEW.source_entry_id AND e.book_code = NEW.book_code
    );

    SELECT RAISE(ABORT, 'ERR_OPEN_ITEM_BOOK_MISMATCH')
    WHERE NEW.vat_entry_id IS NOT NULL
      AND NOT EXISTS (
        SELECT 1 FROM fin_journal_entry e
        WHERE e.org_id = NEW.org_id AND e.id = NEW.vat_entry_id AND e.book_code = NEW.book_code
      );
END;
