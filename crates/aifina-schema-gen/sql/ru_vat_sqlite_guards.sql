-- SQLite 3.54+ STRICT parity guards for `ru_vat_*` operational books, ceilings, and period locks.

CREATE TRIGGER IF NOT EXISTS trg_sqlite_ru_vat_deduction_cap_guard
BEFORE UPDATE ON ru_vat_deduction_cap FOR EACH ROW
WHEN NEW.vat_invoice_id IS NOT OLD.vat_invoice_id
  OR NEW.orig_vat_minor IS NOT OLD.orig_vat_minor
  OR NEW.no_partial_split IS NOT OLD.no_partial_split
  OR NEW.window_expires_on IS NOT OLD.window_expires_on
  OR NEW.currency_code IS NOT OLD.currency_code
BEGIN
    SELECT RAISE(ABORT, 'ERR_RU_VAT_CAP_HEADER_IMMUTABLE');
END;

DROP TRIGGER IF EXISTS trg_sqlite_ru_vat_advance_ledger_guard;
CREATE TRIGGER trg_sqlite_ru_vat_advance_ledger_guard
BEFORE UPDATE ON ru_vat_advance_ledger FOR EACH ROW
WHEN NEW.ledger_kind IS NOT OLD.ledger_kind
  OR NEW.open_item_id IS NOT OLD.open_item_id
  OR NEW.orig_vat_minor IS NOT OLD.orig_vat_minor
  OR NEW.vat_invoice_id IS NOT OLD.vat_invoice_id
  OR NEW.party_id IS NOT OLD.party_id
  OR NEW.currency_code IS NOT OLD.currency_code
BEGIN
    SELECT RAISE(ABORT, 'ERR_RU_VAT_ADVANCE_HEADER_IMMUTABLE');
END;

DROP TRIGGER IF EXISTS trg_sqlite_ru_vat_purchase_book_fu_match;
DROP TRIGGER IF EXISTS trg_sqlite_ru_vat_purchase_book_lock;
CREATE TRIGGER trg_sqlite_ru_vat_purchase_book_lock
BEFORE INSERT ON ru_vat_purchase_book FOR EACH ROW
BEGIN
    SELECT CASE
        WHEN NEW.vat_invoice_id IS NOT NULL AND NOT EXISTS (
            SELECT 1
            FROM ru_vat_invoice inv
            JOIN tax_event ev
              ON ev.org_id = inv.org_id AND ev.id = inv.tax_event_id
            WHERE inv.org_id = NEW.org_id
              AND inv.id = NEW.vat_invoice_id
              AND ev.filing_unit_id = NEW.filing_unit_id
        ) THEN RAISE(ABORT, 'ERR_RU_VAT_FILING_UNIT_MISMATCH')
        WHEN NEW.sheet_kind = 'main' AND EXISTS (
            SELECT 1
            FROM tax_period_lock l
            WHERE l.org_id = NEW.org_id
              AND l.filing_unit_id = NEW.filing_unit_id
              AND l.reporting_period = NEW.vat_period
              AND l.lock_status = 'FILED_LOCKED'
        ) THEN RAISE(ABORT, 'ERR_TAX_PERIOD_LOCKED')
    END;
END;

DROP TRIGGER IF EXISTS trg_sqlite_ru_vat_sales_book_fu_match;
DROP TRIGGER IF EXISTS trg_sqlite_ru_vat_sales_book_lock;
CREATE TRIGGER trg_sqlite_ru_vat_sales_book_lock
BEFORE INSERT ON ru_vat_sales_book FOR EACH ROW
BEGIN
    SELECT CASE
        WHEN NEW.vat_invoice_id IS NOT NULL AND NOT EXISTS (
            SELECT 1
            FROM ru_vat_invoice inv
            JOIN tax_event ev
              ON ev.org_id = inv.org_id AND ev.id = inv.tax_event_id
            WHERE inv.org_id = NEW.org_id
              AND inv.id = NEW.vat_invoice_id
              AND ev.filing_unit_id = NEW.filing_unit_id
        ) THEN RAISE(ABORT, 'ERR_RU_VAT_FILING_UNIT_MISMATCH')
        WHEN NEW.sheet_kind = 'main' AND EXISTS (
            SELECT 1
            FROM tax_period_lock l
            WHERE l.org_id = NEW.org_id
              AND l.filing_unit_id = NEW.filing_unit_id
              AND l.reporting_period = NEW.vat_period
              AND l.lock_status = 'FILED_LOCKED'
        ) THEN RAISE(ABORT, 'ERR_TAX_PERIOD_LOCKED')
    END;
END;
