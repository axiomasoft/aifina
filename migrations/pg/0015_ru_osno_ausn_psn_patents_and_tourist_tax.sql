CREATE TABLE IF NOT EXISTS public.ru_tax_loss_pool (
    id TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id TEXT COLLATE "C" NOT NULL CHECK (org_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    filing_unit_id TEXT COLLATE "C" NOT NULL CHECK (filing_unit_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    origin_tax_year BIGINT NOT NULL CHECK (origin_tax_year BETWEEN 2000 AND 2100),
    source_ledger_entry_id TEXT COLLATE "C" CHECK ((source_ledger_entry_id IS NULL OR (source_ledger_entry_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'))),
    currency_code TEXT COLLATE "C" NOT NULL DEFAULT 'RUB' CHECK (length(currency_code) = 3),
    original_loss_minor BIGINT NOT NULL CHECK (original_loss_minor > 0),
    utilized_loss_minor BIGINT NOT NULL DEFAULT 0 CHECK (utilized_loss_minor >= 0),
    remaining_loss_minor BIGINT NOT NULL CHECK (remaining_loss_minor >= 0),
    status TEXT COLLATE "C" NOT NULL DEFAULT 'OPEN' CHECK (status IN ('OPEN', 'EXHAUSTED')),
    created_at_ms BIGINT NOT NULL,
    updated_at_ms BIGINT NOT NULL,
    PRIMARY KEY (org_id, id),
    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, filing_unit_id) REFERENCES tax_filing_unit (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, source_ledger_entry_id) REFERENCES tax_ledger_entry (org_id, id) ON DELETE RESTRICT,
    CHECK (utilized_loss_minor + remaining_loss_minor = original_loss_minor),
    CHECK ((status = 'EXHAUSTED' AND remaining_loss_minor = 0) OR (status = 'OPEN' AND remaining_loss_minor > 0))
);
CREATE UNIQUE INDEX IF NOT EXISTS ru_tax_loss_pool_unit_year_uq ON public.ru_tax_loss_pool (org_id, filing_unit_id, origin_tax_year, id);
CREATE INDEX IF NOT EXISTS ru_tax_loss_pool_fifo_idx ON public.ru_tax_loss_pool (org_id, filing_unit_id, status, origin_tax_year, id);
CALL axioma.install_paired_force_rls('public', 'ru_tax_loss_pool', 'org_id', NULL, NULL, false, false, false);
DROP TRIGGER IF EXISTS trg_worm_ru_tax_loss_pool_trunc ON public.ru_tax_loss_pool;
CREATE TRIGGER trg_worm_ru_tax_loss_pool_trunc BEFORE TRUNCATE ON public.ru_tax_loss_pool FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_worm_append_only_guard();
CREATE TABLE IF NOT EXISTS public.ru_ausn_monthly_settlement (
    id TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id TEXT COLLATE "C" NOT NULL CHECK (org_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    filing_unit_id TEXT COLLATE "C" NOT NULL CHECK (filing_unit_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    period_month TEXT COLLATE "C" NOT NULL CHECK (length(period_month) = 7),
    ausn_object TEXT COLLATE "C" NOT NULL CHECK (ausn_object IN ('INCOME_8', 'INCOME_MINUS_EXP_20')),
    currency_code TEXT COLLATE "C" NOT NULL DEFAULT 'RUB' CHECK (length(currency_code) = 3),
    bank_markup_deadline_on TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(bank_markup_deadline_on)),
    markup_submitted_at BIGINT,
    local_projected_tax_minor BIGINT NOT NULL CHECK (local_projected_tax_minor >= 0),
    fns_calculated_tax_minor BIGINT CHECK (fns_calculated_tax_minor IS NULL OR fns_calculated_tax_minor >= 0),
    sfr_injury_minor BIGINT NOT NULL DEFAULT 0 CHECK (sfr_injury_minor >= 0),
    payment_due_on TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(payment_due_on)),
    status TEXT COLLATE "C" NOT NULL DEFAULT 'DRAFT' CHECK (status IN ('DRAFT', 'MARKUP_SUBMITTED', 'FNS_NOTIFIED', 'PAID', 'LOST_RIGHT')),
    updated_at_ms BIGINT NOT NULL,
    PRIMARY KEY (org_id, id),
    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, filing_unit_id) REFERENCES tax_filing_unit (org_id, id) ON DELETE RESTRICT
);
CREATE UNIQUE INDEX IF NOT EXISTS ru_ausn_monthly_period_uq ON public.ru_ausn_monthly_settlement (org_id, filing_unit_id, period_month);
CREATE INDEX IF NOT EXISTS ru_ausn_monthly_status_idx ON public.ru_ausn_monthly_settlement (org_id, status, payment_due_on);
CALL axioma.install_paired_force_rls('public', 'ru_ausn_monthly_settlement', 'org_id', NULL, NULL, false, false, false);
DROP TRIGGER IF EXISTS trg_worm_ru_ausn_monthly_settlement_trunc ON public.ru_ausn_monthly_settlement;
CREATE TRIGGER trg_worm_ru_ausn_monthly_settlement_trunc BEFORE TRUNCATE ON public.ru_ausn_monthly_settlement FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_worm_append_only_guard();
CREATE TABLE IF NOT EXISTS public.ru_patent_registry (
    id TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id TEXT COLLATE "C" NOT NULL CHECK (org_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    filing_unit_id TEXT COLLATE "C" NOT NULL CHECK (filing_unit_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    patent_number TEXT COLLATE "C" NOT NULL CHECK (length(patent_number) > 0),
    oktmo TEXT COLLATE "C" NOT NULL CHECK (length(oktmo) > 0),
    activity_code TEXT COLLATE "C" NOT NULL CHECK (length(activity_code) > 0),
    valid_from TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(valid_from)),
    valid_to TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(valid_to)),
    currency_code TEXT COLLATE "C" NOT NULL DEFAULT 'RUB' CHECK (length(currency_code) = 3),
    potential_annual_income_minor BIGINT NOT NULL CHECK (potential_annual_income_minor >= 0),
    calculated_patent_tax_minor BIGINT NOT NULL CHECK (calculated_patent_tax_minor >= 0),
    pay_1_due_on TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(pay_1_due_on)),
    pay_1_minor BIGINT NOT NULL CHECK (pay_1_minor >= 0),
    pay_2_due_on TEXT COLLATE "C" CHECK ((pay_2_due_on IS NULL OR (axioma.is_valid_iso_date(pay_2_due_on)))),
    pay_2_minor BIGINT NOT NULL DEFAULT 0 CHECK (pay_2_minor >= 0),
    insurance_reduction_1112021_minor BIGINT NOT NULL DEFAULT 0 CHECK (insurance_reduction_1112021_minor >= 0),
    status TEXT COLLATE "C" NOT NULL DEFAULT 'ACTIVE' CHECK (status IN ('ACTIVE', 'COMPLETED', 'LOST_RIGHT_RETRO_USN')),
    updated_at_ms BIGINT NOT NULL,
    PRIMARY KEY (org_id, id),
    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, filing_unit_id) REFERENCES tax_filing_unit (org_id, id) ON DELETE RESTRICT,
    CHECK (valid_to >= valid_from),
    CHECK (pay_1_minor + pay_2_minor = calculated_patent_tax_minor),
    CHECK (insurance_reduction_1112021_minor <= calculated_patent_tax_minor),
    CHECK ((pay_2_minor = 0 AND pay_2_due_on IS NULL) OR (pay_2_minor > 0 AND pay_2_due_on IS NOT NULL))
);
CREATE UNIQUE INDEX IF NOT EXISTS ru_patent_registry_number_uq ON public.ru_patent_registry (org_id, patent_number);
CREATE INDEX IF NOT EXISTS ru_patent_registry_period_idx ON public.ru_patent_registry (org_id, filing_unit_id, status, valid_from);
CALL axioma.install_paired_force_rls('public', 'ru_patent_registry', 'org_id', NULL, NULL, false, false, false);
DROP TRIGGER IF EXISTS trg_worm_ru_patent_registry_trunc ON public.ru_patent_registry;
CREATE TRIGGER trg_worm_ru_patent_registry_trunc BEFORE TRUNCATE ON public.ru_patent_registry FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_worm_append_only_guard();
