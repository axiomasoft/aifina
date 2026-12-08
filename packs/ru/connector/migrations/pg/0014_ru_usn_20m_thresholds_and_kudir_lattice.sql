CREATE TABLE IF NOT EXISTS public.ru_usn_kudir_lot_lattice (
    id TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id TEXT COLLATE "C" NOT NULL CHECK (org_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    filing_unit_id TEXT COLLATE "C" NOT NULL CHECK (filing_unit_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    root_cost_lot_id TEXT COLLATE "C" NOT NULL CHECK (root_cost_lot_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    item_variant_id TEXT COLLATE "C" NOT NULL CHECK (item_variant_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    currency_code TEXT COLLATE "C" NOT NULL DEFAULT 'RUB' CHECK (length(currency_code) = 3),
    lattice_rev BIGINT NOT NULL DEFAULT 1 CHECK (lattice_rev > 0),
    paid_on TEXT COLLATE "C" CHECK ((paid_on IS NULL OR (axioma.is_valid_iso_date(paid_on)))),
    expense_category TEXT COLLATE "C" NOT NULL CHECK (expense_category IN ('GOODS_RESALE','SERVICE_MAT_EXPENSE','FA_QUARTERLY_SHARE')),
    received_on TEXT COLLATE "C" CHECK ((received_on IS NULL OR (axioma.is_valid_iso_date(received_on)))),
    is_received_in_stock BOOLEAN NOT NULL,
    qty_rec_micro BIGINT NOT NULL,
    sold_qty_cum_micro BIGINT NOT NULL,
    written_off_qty_micro BIGINT NOT NULL,
    cost_net_minor BIGINT NOT NULL,
    input_vat_minor BIGINT NOT NULL,
    gross_tot_minor BIGINT NOT NULL,
    paid_cum_minor BIGINT NOT NULL,
    recognized_net_cum_minor BIGINT NOT NULL,
    recognized_vat_cum_minor BIGINT NOT NULL,
    vat_kudir_mode TEXT COLLATE "C" NOT NULL CHECK (vat_kudir_mode IN ('SEPARATE_KUDIR_LINE','EXCLUDED_DEDUCTIBLE_22')),
    PRIMARY KEY (org_id, id),
    FOREIGN KEY (org_id,filing_unit_id) REFERENCES tax_filing_unit(org_id,id),
    CHECK (qty_rec_micro >= 0 AND sold_qty_cum_micro >= 0 AND written_off_qty_micro >= 0 AND cost_net_minor >= 0 AND input_vat_minor >= 0 AND paid_cum_minor >= 0 AND recognized_net_cum_minor >= 0 AND recognized_vat_cum_minor >= 0),
    CHECK (gross_tot_minor = cost_net_minor + input_vat_minor AND is_received_in_stock = (received_on IS NOT NULL)),
    CHECK (NOT is_received_in_stock OR (qty_rec_micro > 0 AND sold_qty_cum_micro <= qty_rec_micro - written_off_qty_micro AND paid_cum_minor <= gross_tot_minor))
);
CREATE UNIQUE INDEX IF NOT EXISTS ru_usn_lot_root_uq ON public.ru_usn_kudir_lot_lattice (org_id, root_cost_lot_id);
CREATE UNIQUE INDEX IF NOT EXISTS ru_usn_lot_unit_uq ON public.ru_usn_kudir_lot_lattice (org_id, filing_unit_id, id);
CALL axioma.install_paired_force_rls('public', 'ru_usn_kudir_lot_lattice', 'org_id', NULL, NULL, false, false, false);
DROP TRIGGER IF EXISTS trg_worm_ru_usn_kudir_lot_lattice_trunc ON public.ru_usn_kudir_lot_lattice;
CREATE TRIGGER trg_worm_ru_usn_kudir_lot_lattice_trunc BEFORE TRUNCATE ON public.ru_usn_kudir_lot_lattice FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_worm_append_only_guard();
CREATE TABLE IF NOT EXISTS public.ru_usn_lot_event (
    id TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id TEXT COLLATE "C" NOT NULL CHECK (org_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    filing_unit_id TEXT COLLATE "C" NOT NULL CHECK (filing_unit_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    lot_lattice_id TEXT COLLATE "C" NOT NULL CHECK (lot_lattice_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    tax_event_id TEXT COLLATE "C" NOT NULL CHECK (tax_event_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    source_entry_id TEXT COLLATE "C" NOT NULL CHECK (source_entry_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    source_line_id TEXT COLLATE "C" NOT NULL CHECK (source_line_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    operation_date TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(operation_date)),
    lattice_rev BIGINT NOT NULL,
    event_kind TEXT COLLATE "C" NOT NULL CHECK (event_kind IN ('RECEIPT','SUPPLIER_PAY','CUSTOMER_SALE','CUSTOMER_RETURN','SUPPLIER_RETRO_DISCOUNT_UKD','SHORTAGE_WRITEOFF','LOT_VAT_REGIME_CUT')),
    delta_qty_rec_micro BIGINT NOT NULL,
    delta_sold_qty_micro BIGINT NOT NULL,
    delta_written_off_qty_micro BIGINT NOT NULL,
    delta_cost_net_minor BIGINT NOT NULL,
    delta_input_vat_minor BIGINT NOT NULL,
    delta_paid_minor BIGINT NOT NULL,
    PRIMARY KEY (org_id, id),
    FOREIGN KEY (org_id,filing_unit_id) REFERENCES tax_filing_unit(org_id,id),
    FOREIGN KEY (org_id,filing_unit_id,lot_lattice_id) REFERENCES ru_usn_kudir_lot_lattice(org_id,filing_unit_id,id),
    FOREIGN KEY (org_id,tax_event_id) REFERENCES tax_event(org_id,id),
    FOREIGN KEY (org_id,source_entry_id) REFERENCES fin_journal_entry(org_id,id),
    FOREIGN KEY (org_id,source_line_id) REFERENCES doc_line(org_id,id)
);
CREATE UNIQUE INDEX IF NOT EXISTS ru_usn_event_source_uq ON public.ru_usn_lot_event (org_id, source_line_id);
CREATE UNIQUE INDEX IF NOT EXISTS ru_usn_event_rev_uq ON public.ru_usn_lot_event (org_id, lot_lattice_id, lattice_rev);
CALL axioma.install_paired_force_rls('public', 'ru_usn_lot_event', 'org_id', NULL, NULL, true, false, false);
DROP TRIGGER IF EXISTS trg_worm_ru_usn_lot_event ON public.ru_usn_lot_event;
CREATE TRIGGER trg_worm_ru_usn_lot_event BEFORE UPDATE OR DELETE ON public.ru_usn_lot_event FOR EACH ROW EXECUTE FUNCTION axioma.fn_worm_append_only_guard();
DROP TRIGGER IF EXISTS trg_worm_ru_usn_lot_event_stmt ON public.ru_usn_lot_event;
CREATE TRIGGER trg_worm_ru_usn_lot_event_stmt BEFORE UPDATE OR DELETE ON public.ru_usn_lot_event FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_worm_append_only_guard();
DROP TRIGGER IF EXISTS trg_worm_ru_usn_lot_event_trunc ON public.ru_usn_lot_event;
CREATE TRIGGER trg_worm_ru_usn_lot_event_trunc BEFORE TRUNCATE ON public.ru_usn_lot_event FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_worm_append_only_guard();
CREATE TABLE IF NOT EXISTS public.ru_usn_kudir_entry (
    id TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id TEXT COLLATE "C" NOT NULL CHECK (org_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    filing_unit_id TEXT COLLATE "C" NOT NULL CHECK (filing_unit_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    lot_lattice_id TEXT COLLATE "C" CHECK ((lot_lattice_id IS NULL OR (lot_lattice_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'))),
    tax_event_id TEXT COLLATE "C" NOT NULL CHECK (tax_event_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    source_entry_id TEXT COLLATE "C" NOT NULL CHECK (source_entry_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    currency_code TEXT COLLATE "C" NOT NULL DEFAULT 'RUB' CHECK (length(currency_code) = 3),
    book_section TEXT COLLATE "C" NOT NULL CHECK (book_section IN ('SEC1_USN','SEC4_INSURANCE_REDUCTION','PATENT_INCOME_BOOK')),
    tax_year BIGINT NOT NULL,
    quarter_no BIGINT NOT NULL CHECK (quarter_no BETWEEN 1 AND 4),
    operation_date TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(operation_date)),
    primary_doc_ref_text TEXT COLLATE "C" NOT NULL,
    operation_content TEXT COLLATE "C" NOT NULL,
    entry_category TEXT COLLATE "C" NOT NULL CHECK (entry_category IN ('CASH_INCOME','REFUND_INCOME_STORNO','GOODS_COST_PP23','INPUT_VAT_PP8','FX_SPREAD_PP45','PAYROLL_EXPENSE','SERVICE_MAT_EXPENSE','FA_QUARTERLY_SHARE')),
    income_gr4_minor BIGINT NOT NULL,
    expense_gr5_minor BIGINT NOT NULL,
    ytd_income_minor BIGINT NOT NULL,
    vat_mode TEXT COLLATE "C",
    effective_from TEXT COLLATE "C" CHECK ((effective_from IS NULL OR (axioma.is_valid_iso_date(effective_from)))),
    PRIMARY KEY (org_id, id),
    FOREIGN KEY (org_id,filing_unit_id) REFERENCES tax_filing_unit(org_id,id),
    FOREIGN KEY (org_id,filing_unit_id,lot_lattice_id) REFERENCES ru_usn_kudir_lot_lattice(org_id,filing_unit_id,id),
    FOREIGN KEY (org_id,tax_event_id) REFERENCES tax_event(org_id,id),
    FOREIGN KEY (org_id,source_entry_id) REFERENCES fin_journal_entry(org_id,id)
);
CREATE INDEX IF NOT EXISTS ru_usn_kudir_period_idx ON public.ru_usn_kudir_entry (org_id, filing_unit_id, operation_date, id);
CREATE UNIQUE INDEX IF NOT EXISTS ru_usn_cash_source_uq ON public.ru_usn_kudir_entry (org_id, source_entry_id) WHERE (lot_lattice_id IS NULL);
CALL axioma.install_paired_force_rls('public', 'ru_usn_kudir_entry', 'org_id', NULL, NULL, true, false, false);
DROP TRIGGER IF EXISTS trg_worm_ru_usn_kudir_entry ON public.ru_usn_kudir_entry;
CREATE TRIGGER trg_worm_ru_usn_kudir_entry BEFORE UPDATE OR DELETE ON public.ru_usn_kudir_entry FOR EACH ROW EXECUTE FUNCTION axioma.fn_worm_append_only_guard();
DROP TRIGGER IF EXISTS trg_worm_ru_usn_kudir_entry_stmt ON public.ru_usn_kudir_entry;
CREATE TRIGGER trg_worm_ru_usn_kudir_entry_stmt BEFORE UPDATE OR DELETE ON public.ru_usn_kudir_entry FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_worm_append_only_guard();
DROP TRIGGER IF EXISTS trg_worm_ru_usn_kudir_entry_trunc ON public.ru_usn_kudir_entry;
CREATE TRIGGER trg_worm_ru_usn_kudir_entry_trunc BEFORE TRUNCATE ON public.ru_usn_kudir_entry FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_worm_append_only_guard();
