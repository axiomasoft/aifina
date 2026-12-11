CREATE TABLE IF NOT EXISTS ru_usn_kudir_lot_lattice (
    id TEXT NOT NULL COLLATE BINARY CHECK (length(id) BETWEEN 30 AND 31),
    org_id TEXT NOT NULL COLLATE BINARY CHECK (length(org_id) BETWEEN 30 AND 31),
    filing_unit_id TEXT NOT NULL COLLATE BINARY CHECK (length(filing_unit_id) BETWEEN 30 AND 31),
    root_cost_lot_id TEXT NOT NULL COLLATE BINARY CHECK (length(root_cost_lot_id) BETWEEN 30 AND 31),
    item_variant_id TEXT NOT NULL COLLATE BINARY CHECK (length(item_variant_id) BETWEEN 30 AND 31),
    currency_code TEXT NOT NULL COLLATE BINARY DEFAULT 'RUB' CHECK (length(currency_code) = 3),
    lattice_rev INTEGER NOT NULL DEFAULT 1 CHECK (lattice_rev > 0),
    paid_on TEXT COLLATE BINARY CHECK ((paid_on IS NULL OR (length(paid_on) = 10 AND date(paid_on, '+0 days') IS paid_on))),
    expense_category TEXT NOT NULL COLLATE BINARY CHECK (expense_category IN ('GOODS_RESALE','SERVICE_MAT_EXPENSE','FA_QUARTERLY_SHARE')),
    received_on TEXT COLLATE BINARY CHECK ((received_on IS NULL OR (length(received_on) = 10 AND date(received_on, '+0 days') IS received_on))),
    is_received_in_stock INTEGER NOT NULL CHECK (is_received_in_stock IN (0, 1)),
    qty_rec_micro INTEGER NOT NULL,
    sold_qty_cum_micro INTEGER NOT NULL,
    written_off_qty_micro INTEGER NOT NULL,
    cost_net_minor INTEGER NOT NULL,
    input_vat_minor INTEGER NOT NULL,
    gross_tot_minor INTEGER NOT NULL,
    paid_cum_minor INTEGER NOT NULL,
    recognized_net_cum_minor INTEGER NOT NULL,
    recognized_vat_cum_minor INTEGER NOT NULL,
    vat_kudir_mode TEXT NOT NULL COLLATE BINARY CHECK (vat_kudir_mode IN ('SEPARATE_KUDIR_LINE','EXCLUDED_DEDUCTIBLE_22')),
    PRIMARY KEY (org_id, id),
    FOREIGN KEY (org_id,filing_unit_id) REFERENCES tax_filing_unit(org_id,id),
    CHECK (qty_rec_micro >= 0 AND sold_qty_cum_micro >= 0 AND written_off_qty_micro >= 0 AND cost_net_minor >= 0 AND input_vat_minor >= 0 AND paid_cum_minor >= 0 AND recognized_net_cum_minor >= 0 AND recognized_vat_cum_minor >= 0),
    CHECK (gross_tot_minor = cost_net_minor + input_vat_minor AND is_received_in_stock = (received_on IS NOT NULL)),
    CHECK (NOT is_received_in_stock OR (qty_rec_micro > 0 AND sold_qty_cum_micro <= qty_rec_micro - written_off_qty_micro AND paid_cum_minor <= gross_tot_minor))
) STRICT;
CREATE UNIQUE INDEX IF NOT EXISTS ru_usn_lot_root_uq ON ru_usn_kudir_lot_lattice (org_id, root_cost_lot_id);
CREATE UNIQUE INDEX IF NOT EXISTS ru_usn_lot_unit_uq ON ru_usn_kudir_lot_lattice (org_id, filing_unit_id, id);
CREATE TABLE IF NOT EXISTS ru_usn_lot_event (
    id TEXT NOT NULL COLLATE BINARY CHECK (length(id) BETWEEN 30 AND 31),
    org_id TEXT NOT NULL COLLATE BINARY CHECK (length(org_id) BETWEEN 30 AND 31),
    filing_unit_id TEXT NOT NULL COLLATE BINARY CHECK (length(filing_unit_id) BETWEEN 30 AND 31),
    lot_lattice_id TEXT NOT NULL COLLATE BINARY CHECK (length(lot_lattice_id) BETWEEN 30 AND 31),
    tax_event_id TEXT NOT NULL COLLATE BINARY CHECK (length(tax_event_id) BETWEEN 30 AND 31),
    source_entry_id TEXT NOT NULL COLLATE BINARY CHECK (length(source_entry_id) BETWEEN 30 AND 31),
    source_line_id TEXT NOT NULL COLLATE BINARY CHECK (length(source_line_id) BETWEEN 30 AND 31),
    operation_date TEXT NOT NULL COLLATE BINARY CHECK (length(operation_date) = 10 AND date(operation_date, '+0 days') IS operation_date),
    lattice_rev INTEGER NOT NULL,
    event_kind TEXT NOT NULL COLLATE BINARY CHECK (event_kind IN ('RECEIPT','SUPPLIER_PAY','CUSTOMER_SALE','CUSTOMER_RETURN','SUPPLIER_RETRO_DISCOUNT_UKD','SHORTAGE_WRITEOFF','LOT_VAT_REGIME_CUT')),
    delta_qty_rec_micro INTEGER NOT NULL,
    delta_sold_qty_micro INTEGER NOT NULL,
    delta_written_off_qty_micro INTEGER NOT NULL,
    delta_cost_net_minor INTEGER NOT NULL,
    delta_input_vat_minor INTEGER NOT NULL,
    delta_paid_minor INTEGER NOT NULL,
    PRIMARY KEY (org_id, id),
    FOREIGN KEY (org_id,filing_unit_id) REFERENCES tax_filing_unit(org_id,id),
    FOREIGN KEY (org_id,filing_unit_id,lot_lattice_id) REFERENCES ru_usn_kudir_lot_lattice(org_id,filing_unit_id,id),
    FOREIGN KEY (org_id,tax_event_id) REFERENCES tax_event(org_id,id),
    FOREIGN KEY (org_id,source_entry_id) REFERENCES fin_journal_entry(org_id,id),
    FOREIGN KEY (org_id,source_line_id) REFERENCES doc_line(org_id,id)
) STRICT;
CREATE UNIQUE INDEX IF NOT EXISTS ru_usn_event_source_uq ON ru_usn_lot_event (org_id, source_line_id);
CREATE UNIQUE INDEX IF NOT EXISTS ru_usn_event_rev_uq ON ru_usn_lot_event (org_id, lot_lattice_id, lattice_rev);
CREATE TRIGGER IF NOT EXISTS trg_sqlite_worm_ru_usn_lot_event_upd BEFORE UPDATE ON ru_usn_lot_event BEGIN SELECT RAISE(ABORT, 'ERR_WORM_IMMUTABLE'); END;
CREATE TRIGGER IF NOT EXISTS trg_sqlite_worm_ru_usn_lot_event_del BEFORE DELETE ON ru_usn_lot_event BEGIN SELECT RAISE(ABORT, 'ERR_WORM_IMMUTABLE'); END;
CREATE TABLE IF NOT EXISTS ru_usn_kudir_entry (
    id TEXT NOT NULL COLLATE BINARY CHECK (length(id) BETWEEN 30 AND 31),
    org_id TEXT NOT NULL COLLATE BINARY CHECK (length(org_id) BETWEEN 30 AND 31),
    filing_unit_id TEXT NOT NULL COLLATE BINARY CHECK (length(filing_unit_id) BETWEEN 30 AND 31),
    lot_lattice_id TEXT COLLATE BINARY CHECK ((lot_lattice_id IS NULL OR (length(lot_lattice_id) BETWEEN 30 AND 31))),
    tax_event_id TEXT NOT NULL COLLATE BINARY CHECK (length(tax_event_id) BETWEEN 30 AND 31),
    source_entry_id TEXT NOT NULL COLLATE BINARY CHECK (length(source_entry_id) BETWEEN 30 AND 31),
    currency_code TEXT NOT NULL COLLATE BINARY DEFAULT 'RUB' CHECK (length(currency_code) = 3),
    book_section TEXT NOT NULL COLLATE BINARY CHECK (book_section IN ('SEC1_USN','SEC4_INSURANCE_REDUCTION','PATENT_INCOME_BOOK')),
    tax_year INTEGER NOT NULL,
    quarter_no INTEGER NOT NULL CHECK (quarter_no BETWEEN 1 AND 4),
    operation_date TEXT NOT NULL COLLATE BINARY CHECK (length(operation_date) = 10 AND date(operation_date, '+0 days') IS operation_date),
    primary_doc_ref_text TEXT NOT NULL COLLATE BINARY,
    operation_content TEXT NOT NULL COLLATE BINARY,
    entry_category TEXT NOT NULL COLLATE BINARY CHECK (entry_category IN ('CASH_INCOME','REFUND_INCOME_STORNO','GOODS_COST_PP23','INPUT_VAT_PP8','FX_SPREAD_PP45','PAYROLL_EXPENSE','SERVICE_MAT_EXPENSE','FA_QUARTERLY_SHARE')),
    income_gr4_minor INTEGER NOT NULL,
    expense_gr5_minor INTEGER NOT NULL,
    ytd_income_minor INTEGER NOT NULL,
    vat_mode TEXT COLLATE BINARY,
    effective_from TEXT COLLATE BINARY CHECK ((effective_from IS NULL OR (length(effective_from) = 10 AND date(effective_from, '+0 days') IS effective_from))),
    PRIMARY KEY (org_id, id),
    FOREIGN KEY (org_id,filing_unit_id) REFERENCES tax_filing_unit(org_id,id),
    FOREIGN KEY (org_id,filing_unit_id,lot_lattice_id) REFERENCES ru_usn_kudir_lot_lattice(org_id,filing_unit_id,id),
    FOREIGN KEY (org_id,tax_event_id) REFERENCES tax_event(org_id,id),
    FOREIGN KEY (org_id,source_entry_id) REFERENCES fin_journal_entry(org_id,id)
) STRICT;
CREATE INDEX IF NOT EXISTS ru_usn_kudir_period_idx ON ru_usn_kudir_entry (org_id, filing_unit_id, operation_date, id);
CREATE UNIQUE INDEX IF NOT EXISTS ru_usn_cash_source_uq ON ru_usn_kudir_entry (org_id, source_entry_id) WHERE (lot_lattice_id IS NULL);
CREATE TRIGGER IF NOT EXISTS trg_sqlite_worm_ru_usn_kudir_entry_upd BEFORE UPDATE ON ru_usn_kudir_entry BEGIN SELECT RAISE(ABORT, 'ERR_WORM_IMMUTABLE'); END;
CREATE TRIGGER IF NOT EXISTS trg_sqlite_worm_ru_usn_kudir_entry_del BEFORE DELETE ON ru_usn_kudir_entry BEGIN SELECT RAISE(ABORT, 'ERR_WORM_IMMUTABLE'); END;
