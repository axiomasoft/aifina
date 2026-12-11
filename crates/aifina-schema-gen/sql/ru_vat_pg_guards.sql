-- PostgreSQL 19 guards for `ru_vat_*` operational books, deduction ceilings, and period locks.

CREATE OR REPLACE FUNCTION axioma.fn_ru_vat_deduction_cap_guard()
RETURNS trigger
LANGUAGE plpgsql
AS $$
BEGIN
    IF NEW.vat_invoice_id <> OLD.vat_invoice_id
        OR NEW.orig_vat_minor <> OLD.orig_vat_minor
        OR NEW.no_partial_split <> OLD.no_partial_split
        OR NEW.window_expires_on <> OLD.window_expires_on
        OR NEW.currency_code <> OLD.currency_code
    THEN
        RAISE EXCEPTION 'ERR_RU_VAT_CAP_HEADER_IMMUTABLE' USING ERRCODE = 'P0001';
    END IF;
    RETURN NEW;
END;
$$;

DROP TRIGGER IF EXISTS trg_ru_vat_deduction_cap_guard ON public.ru_vat_deduction_cap;
CREATE TRIGGER trg_ru_vat_deduction_cap_guard
    BEFORE UPDATE ON public.ru_vat_deduction_cap
    FOR EACH ROW EXECUTE FUNCTION axioma.fn_ru_vat_deduction_cap_guard();

CREATE OR REPLACE FUNCTION axioma.fn_ru_vat_advance_ledger_guard()
RETURNS trigger
LANGUAGE plpgsql
AS $$
BEGIN
    IF NEW.ledger_kind <> OLD.ledger_kind
        OR NEW.open_item_id IS DISTINCT FROM OLD.open_item_id
        OR NEW.orig_vat_minor <> OLD.orig_vat_minor
        OR NEW.vat_invoice_id <> OLD.vat_invoice_id
        OR NEW.party_id <> OLD.party_id
        OR NEW.currency_code <> OLD.currency_code
    THEN
        RAISE EXCEPTION 'ERR_RU_VAT_ADVANCE_HEADER_IMMUTABLE' USING ERRCODE = 'P0001';
    END IF;
    RETURN NEW;
END;
$$;

DROP TRIGGER IF EXISTS trg_ru_vat_advance_ledger_guard ON public.ru_vat_advance_ledger;
CREATE TRIGGER trg_ru_vat_advance_ledger_guard
    BEFORE UPDATE ON public.ru_vat_advance_ledger
    FOR EACH ROW EXECUTE FUNCTION axioma.fn_ru_vat_advance_ledger_guard();

CREATE OR REPLACE FUNCTION axioma.fn_ru_vat_book_period_lock_guard()
RETURNS trigger
LANGUAGE plpgsql
AS $$
BEGIN
    IF NEW.vat_invoice_id IS NOT NULL AND NOT EXISTS (
        SELECT 1
        FROM public.ru_vat_invoice inv
        JOIN public.tax_event ev
          ON ev.org_id = inv.org_id AND ev.id = inv.tax_event_id
        WHERE inv.org_id = NEW.org_id
          AND inv.id = NEW.vat_invoice_id
          AND ev.filing_unit_id = NEW.filing_unit_id
    ) THEN
        RAISE EXCEPTION 'ERR_RU_VAT_FILING_UNIT_MISMATCH' USING ERRCODE = 'P0001';
    END IF;
    IF NEW.sheet_kind = 'main' AND EXISTS (
        SELECT 1
        FROM public.tax_period_lock l
        WHERE l.org_id = NEW.org_id
          AND l.filing_unit_id = NEW.filing_unit_id
          AND l.reporting_period = NEW.vat_period
          AND l.lock_status = 'FILED_LOCKED'
    ) THEN
        RAISE EXCEPTION 'ERR_TAX_PERIOD_LOCKED' USING ERRCODE = 'P0001';
    END IF;
    RETURN NEW;
END;
$$;

DROP TRIGGER IF EXISTS trg_ru_vat_purchase_book_lock ON public.ru_vat_purchase_book;
CREATE TRIGGER trg_ru_vat_purchase_book_lock
    BEFORE INSERT ON public.ru_vat_purchase_book
    FOR EACH ROW EXECUTE FUNCTION axioma.fn_ru_vat_book_period_lock_guard();

DROP TRIGGER IF EXISTS trg_ru_vat_sales_book_lock ON public.ru_vat_sales_book;
CREATE TRIGGER trg_ru_vat_sales_book_lock
    BEFORE INSERT ON public.ru_vat_sales_book
    FOR EACH ROW EXECUTE FUNCTION axioma.fn_ru_vat_book_period_lock_guard();
