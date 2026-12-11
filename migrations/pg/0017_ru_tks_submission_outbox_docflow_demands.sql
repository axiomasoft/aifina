CREATE TABLE IF NOT EXISTS public.ru_tax_submission_outbox (
    id TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id TEXT COLLATE "C" NOT NULL CHECK (org_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    snapshot_id TEXT COLLATE "C" NOT NULL CHECK (snapshot_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    fns_authority_code TEXT COLLATE "C" NOT NULL CHECK (length(fns_authority_code) = 4),
    form_knd TEXT COLLATE "C" NOT NULL CHECK (length(form_knd) = 7),
    artifact_sha256 TEXT COLLATE "C" NOT NULL CHECK (length(artifact_sha256) = 64 AND artifact_sha256 = lower(artifact_sha256)),
    created_at_ms BIGINT NOT NULL,
    PRIMARY KEY (org_id, id),
    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, snapshot_id) REFERENCES tax_return_snapshot (org_id, id) ON DELETE RESTRICT
);
CREATE UNIQUE INDEX IF NOT EXISTS ru_tax_submission_artifact_uq ON public.ru_tax_submission_outbox (org_id, fns_authority_code, artifact_sha256);
CALL axioma.install_paired_force_rls('public', 'ru_tax_submission_outbox', 'org_id', NULL, NULL, true, false, false);
DROP TRIGGER IF EXISTS trg_worm_ru_tax_submission_outbox ON public.ru_tax_submission_outbox;
CREATE TRIGGER trg_worm_ru_tax_submission_outbox BEFORE UPDATE OR DELETE ON public.ru_tax_submission_outbox FOR EACH ROW EXECUTE FUNCTION axioma.fn_worm_append_only_guard();
DROP TRIGGER IF EXISTS trg_worm_ru_tax_submission_outbox_stmt ON public.ru_tax_submission_outbox;
CREATE TRIGGER trg_worm_ru_tax_submission_outbox_stmt BEFORE UPDATE OR DELETE ON public.ru_tax_submission_outbox FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_worm_append_only_guard();
DROP TRIGGER IF EXISTS trg_worm_ru_tax_submission_outbox_trunc ON public.ru_tax_submission_outbox;
CREATE TRIGGER trg_worm_ru_tax_submission_outbox_trunc BEFORE TRUNCATE ON public.ru_tax_submission_outbox FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_worm_append_only_guard();
CREATE TABLE IF NOT EXISTS public.ru_tks_docflow (
    id TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id TEXT COLLATE "C" NOT NULL CHECK (org_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    submission_id TEXT COLLATE "C" CHECK ((submission_id IS NULL OR (submission_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'))),
    operator_name TEXT COLLATE "C" NOT NULL,
    operator_docflow_id TEXT COLLATE "C" NOT NULL,
    state TEXT COLLATE "C" NOT NULL CHECK (state IN ('QUEUED','SENT','DELIVERED_OPERATOR','RECEIVED_FNS','ACCEPTED','REJECTED','CLARIFICATION_REQUESTED')),
    updated_at_ms BIGINT NOT NULL,
    PRIMARY KEY (org_id, id),
    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, submission_id) REFERENCES ru_tax_submission_outbox (org_id, id) ON DELETE RESTRICT
);
CREATE UNIQUE INDEX IF NOT EXISTS ru_tks_operator_flow_uq ON public.ru_tks_docflow (org_id, operator_name, operator_docflow_id);
CALL axioma.install_paired_force_rls('public', 'ru_tks_docflow', 'org_id', NULL, NULL, false, false, false);
DROP TRIGGER IF EXISTS trg_worm_ru_tks_docflow_trunc ON public.ru_tks_docflow;
CREATE TRIGGER trg_worm_ru_tks_docflow_trunc BEFORE TRUNCATE ON public.ru_tks_docflow FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_worm_append_only_guard();
CREATE TABLE IF NOT EXISTS public.ru_tks_demand (
    id TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id TEXT COLLATE "C" NOT NULL CHECK (org_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    docflow_id TEXT COLLATE "C" NOT NULL CHECK (docflow_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    demand_number TEXT COLLATE "C" NOT NULL,
    form_knd TEXT COLLATE "C" NOT NULL CHECK (form_knd = '1165050'),
    article TEXT COLLATE "C" NOT NULL CHECK (article IN ('88.3','93.1','93')),
    delivered_on TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(delivered_on)),
    received_on TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(received_on) AND received_on >= delivered_on),
    receipt_due_on TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(receipt_due_on) AND receipt_due_on > delivered_on),
    answer_due_on TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(answer_due_on) AND answer_due_on > received_on),
    receipt_sent_at_ms BIGINT,
    fns_authority_code TEXT COLLATE "C" CHECK (length(fns_authority_code) = 4),
    PRIMARY KEY (org_id, id),
    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, docflow_id) REFERENCES ru_tks_docflow (org_id, id) ON DELETE RESTRICT
);
CREATE UNIQUE INDEX IF NOT EXISTS ru_tks_flow_demand_uq ON public.ru_tks_demand (org_id, docflow_id, demand_number);
CALL axioma.install_paired_force_rls('public', 'ru_tks_demand', 'org_id', NULL, NULL, false, false, false);
DROP TRIGGER IF EXISTS trg_worm_ru_tks_demand_trunc ON public.ru_tks_demand;
CREATE TRIGGER trg_worm_ru_tks_demand_trunc BEFORE TRUNCATE ON public.ru_tks_demand FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_worm_append_only_guard();
CREATE TABLE IF NOT EXISTS public.ru_tks_demand_item_submission (
    id TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id TEXT COLLATE "C" NOT NULL CHECK (org_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    demand_id TEXT COLLATE "C" NOT NULL CHECK (demand_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    item_code TEXT COLLATE "C" NOT NULL,
    submission_id TEXT COLLATE "C" NOT NULL CHECK (submission_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    PRIMARY KEY (org_id, id),
    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, demand_id) REFERENCES ru_tks_demand (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, submission_id) REFERENCES ru_tax_submission_outbox (org_id, id) ON DELETE RESTRICT
);
CREATE UNIQUE INDEX IF NOT EXISTS ru_tks_demand_item_submission_uq ON public.ru_tks_demand_item_submission (org_id, demand_id, item_code, submission_id);
CALL axioma.install_paired_force_rls('public', 'ru_tks_demand_item_submission', 'org_id', NULL, NULL, true, false, false);
DROP TRIGGER IF EXISTS trg_worm_ru_tks_demand_item_submission ON public.ru_tks_demand_item_submission;
CREATE TRIGGER trg_worm_ru_tks_demand_item_submission BEFORE UPDATE OR DELETE ON public.ru_tks_demand_item_submission FOR EACH ROW EXECUTE FUNCTION axioma.fn_worm_append_only_guard();
DROP TRIGGER IF EXISTS trg_worm_ru_tks_demand_item_submission_stmt ON public.ru_tks_demand_item_submission;
CREATE TRIGGER trg_worm_ru_tks_demand_item_submission_stmt BEFORE UPDATE OR DELETE ON public.ru_tks_demand_item_submission FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_worm_append_only_guard();
DROP TRIGGER IF EXISTS trg_worm_ru_tks_demand_item_submission_trunc ON public.ru_tks_demand_item_submission;
CREATE TRIGGER trg_worm_ru_tks_demand_item_submission_trunc BEFORE TRUNCATE ON public.ru_tks_demand_item_submission FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_worm_append_only_guard();
