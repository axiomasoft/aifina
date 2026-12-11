CREATE TABLE IF NOT EXISTS ru_tax_loss_pool (
    id TEXT NOT NULL COLLATE BINARY CHECK (length(id) BETWEEN 30 AND 31),
    org_id TEXT NOT NULL COLLATE BINARY CHECK (length(org_id) BETWEEN 30 AND 31),
    filing_unit_id TEXT NOT NULL COLLATE BINARY CHECK (length(filing_unit_id) BETWEEN 30 AND 31),
    origin_tax_year INTEGER NOT NULL CHECK (origin_tax_year BETWEEN 2000 AND 2100),
    source_ledger_entry_id TEXT COLLATE BINARY CHECK ((source_ledger_entry_id IS NULL OR (length(source_ledger_entry_id) BETWEEN 30 AND 31))),
    currency_code TEXT NOT NULL COLLATE BINARY DEFAULT 'RUB' CHECK (length(currency_code) = 3),
    original_loss_minor INTEGER NOT NULL CHECK (original_loss_minor > 0),
    utilized_loss_minor INTEGER NOT NULL DEFAULT 0 CHECK (utilized_loss_minor >= 0),
    remaining_loss_minor INTEGER NOT NULL CHECK (remaining_loss_minor >= 0),
    status TEXT NOT NULL COLLATE BINARY DEFAULT 'OPEN' CHECK (status IN ('OPEN', 'EXHAUSTED')),
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL,
    PRIMARY KEY (org_id, id),
    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, filing_unit_id) REFERENCES tax_filing_unit (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, source_ledger_entry_id) REFERENCES tax_ledger_entry (org_id, id) ON DELETE RESTRICT,
    CHECK (utilized_loss_minor + remaining_loss_minor = original_loss_minor),
    CHECK ((status = 'EXHAUSTED' AND remaining_loss_minor = 0) OR (status = 'OPEN' AND remaining_loss_minor > 0))
) STRICT;
CREATE UNIQUE INDEX IF NOT EXISTS ru_tax_loss_pool_unit_year_uq ON ru_tax_loss_pool (org_id, filing_unit_id, origin_tax_year, id);
CREATE INDEX IF NOT EXISTS ru_tax_loss_pool_fifo_idx ON ru_tax_loss_pool (org_id, filing_unit_id, status, origin_tax_year, id);
CREATE TABLE IF NOT EXISTS ru_ausn_monthly_settlement (
    id TEXT NOT NULL COLLATE BINARY CHECK (length(id) BETWEEN 30 AND 31),
    org_id TEXT NOT NULL COLLATE BINARY CHECK (length(org_id) BETWEEN 30 AND 31),
    filing_unit_id TEXT NOT NULL COLLATE BINARY CHECK (length(filing_unit_id) BETWEEN 30 AND 31),
    period_month TEXT NOT NULL COLLATE BINARY CHECK (length(period_month) = 7),
    ausn_object TEXT NOT NULL COLLATE BINARY CHECK (ausn_object IN ('INCOME_8', 'INCOME_MINUS_EXP_20')),
    currency_code TEXT NOT NULL COLLATE BINARY DEFAULT 'RUB' CHECK (length(currency_code) = 3),
    bank_markup_deadline_on TEXT NOT NULL COLLATE BINARY CHECK (length(bank_markup_deadline_on) = 10 AND date(bank_markup_deadline_on, '+0 days') IS bank_markup_deadline_on),
    markup_submitted_at INTEGER,
    local_projected_tax_minor INTEGER NOT NULL CHECK (local_projected_tax_minor >= 0),
    fns_calculated_tax_minor INTEGER CHECK (fns_calculated_tax_minor IS NULL OR fns_calculated_tax_minor >= 0),
    sfr_injury_minor INTEGER NOT NULL DEFAULT 0 CHECK (sfr_injury_minor >= 0),
    payment_due_on TEXT NOT NULL COLLATE BINARY CHECK (length(payment_due_on) = 10 AND date(payment_due_on, '+0 days') IS payment_due_on),
    status TEXT NOT NULL COLLATE BINARY DEFAULT 'DRAFT' CHECK (status IN ('DRAFT', 'MARKUP_SUBMITTED', 'FNS_NOTIFIED', 'PAID', 'LOST_RIGHT')),
    updated_at_ms INTEGER NOT NULL,
    PRIMARY KEY (org_id, id),
    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, filing_unit_id) REFERENCES tax_filing_unit (org_id, id) ON DELETE RESTRICT
) STRICT;
CREATE UNIQUE INDEX IF NOT EXISTS ru_ausn_monthly_period_uq ON ru_ausn_monthly_settlement (org_id, filing_unit_id, period_month);
CREATE INDEX IF NOT EXISTS ru_ausn_monthly_status_idx ON ru_ausn_monthly_settlement (org_id, status, payment_due_on);
CREATE TABLE IF NOT EXISTS ru_patent_registry (
    id TEXT NOT NULL COLLATE BINARY CHECK (length(id) BETWEEN 30 AND 31),
    org_id TEXT NOT NULL COLLATE BINARY CHECK (length(org_id) BETWEEN 30 AND 31),
    filing_unit_id TEXT NOT NULL COLLATE BINARY CHECK (length(filing_unit_id) BETWEEN 30 AND 31),
    patent_number TEXT NOT NULL COLLATE BINARY CHECK (length(patent_number) > 0),
    oktmo TEXT NOT NULL COLLATE BINARY CHECK (length(oktmo) > 0),
    activity_code TEXT NOT NULL COLLATE BINARY CHECK (length(activity_code) > 0),
    valid_from TEXT NOT NULL COLLATE BINARY CHECK (length(valid_from) = 10 AND date(valid_from, '+0 days') IS valid_from),
    valid_to TEXT NOT NULL COLLATE BINARY CHECK (length(valid_to) = 10 AND date(valid_to, '+0 days') IS valid_to),
    currency_code TEXT NOT NULL COLLATE BINARY DEFAULT 'RUB' CHECK (length(currency_code) = 3),
    potential_annual_income_minor INTEGER NOT NULL CHECK (potential_annual_income_minor >= 0),
    calculated_patent_tax_minor INTEGER NOT NULL CHECK (calculated_patent_tax_minor >= 0),
    pay_1_due_on TEXT NOT NULL COLLATE BINARY CHECK (length(pay_1_due_on) = 10 AND date(pay_1_due_on, '+0 days') IS pay_1_due_on),
    pay_1_minor INTEGER NOT NULL CHECK (pay_1_minor >= 0),
    pay_2_due_on TEXT COLLATE BINARY CHECK ((pay_2_due_on IS NULL OR (length(pay_2_due_on) = 10 AND date(pay_2_due_on, '+0 days') IS pay_2_due_on))),
    pay_2_minor INTEGER NOT NULL DEFAULT 0 CHECK (pay_2_minor >= 0),
    insurance_reduction_1112021_minor INTEGER NOT NULL DEFAULT 0 CHECK (insurance_reduction_1112021_minor >= 0),
    status TEXT NOT NULL COLLATE BINARY DEFAULT 'ACTIVE' CHECK (status IN ('ACTIVE', 'COMPLETED', 'LOST_RIGHT_RETRO_USN')),
    updated_at_ms INTEGER NOT NULL,
    PRIMARY KEY (org_id, id),
    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, filing_unit_id) REFERENCES tax_filing_unit (org_id, id) ON DELETE RESTRICT,
    CHECK (valid_to >= valid_from),
    CHECK (pay_1_minor + pay_2_minor = calculated_patent_tax_minor),
    CHECK (insurance_reduction_1112021_minor <= calculated_patent_tax_minor),
    CHECK ((pay_2_minor = 0 AND pay_2_due_on IS NULL) OR (pay_2_minor > 0 AND pay_2_due_on IS NOT NULL))
) STRICT;
CREATE UNIQUE INDEX IF NOT EXISTS ru_patent_registry_number_uq ON ru_patent_registry (org_id, patent_number);
CREATE INDEX IF NOT EXISTS ru_patent_registry_period_idx ON ru_patent_registry (org_id, filing_unit_id, status, valid_from);
