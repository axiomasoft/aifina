CREATE TABLE IF NOT EXISTS ru_tax_submission_outbox (
    id TEXT NOT NULL COLLATE BINARY CHECK (length(id) BETWEEN 30 AND 31),
    org_id TEXT NOT NULL COLLATE BINARY CHECK (length(org_id) BETWEEN 30 AND 31),
    snapshot_id TEXT NOT NULL COLLATE BINARY CHECK (length(snapshot_id) BETWEEN 30 AND 31),
    fns_authority_code TEXT NOT NULL COLLATE BINARY CHECK (length(fns_authority_code) = 4),
    form_knd TEXT NOT NULL COLLATE BINARY CHECK (length(form_knd) = 7),
    artifact_sha256 TEXT NOT NULL COLLATE BINARY CHECK (length(artifact_sha256) = 64 AND artifact_sha256 = lower(artifact_sha256)),
    created_at_ms INTEGER NOT NULL,
    PRIMARY KEY (org_id, id),
    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, snapshot_id) REFERENCES tax_return_snapshot (org_id, id) ON DELETE RESTRICT
) STRICT;
CREATE UNIQUE INDEX IF NOT EXISTS ru_tax_submission_artifact_uq ON ru_tax_submission_outbox (org_id, fns_authority_code, artifact_sha256);
CREATE TRIGGER IF NOT EXISTS trg_sqlite_worm_ru_tax_submission_outbox_upd BEFORE UPDATE ON ru_tax_submission_outbox BEGIN SELECT RAISE(ABORT, 'ERR_WORM_IMMUTABLE'); END;
CREATE TRIGGER IF NOT EXISTS trg_sqlite_worm_ru_tax_submission_outbox_del BEFORE DELETE ON ru_tax_submission_outbox BEGIN SELECT RAISE(ABORT, 'ERR_WORM_IMMUTABLE'); END;
CREATE TABLE IF NOT EXISTS ru_tks_docflow (
    id TEXT NOT NULL COLLATE BINARY CHECK (length(id) BETWEEN 30 AND 31),
    org_id TEXT NOT NULL COLLATE BINARY CHECK (length(org_id) BETWEEN 30 AND 31),
    submission_id TEXT COLLATE BINARY CHECK ((submission_id IS NULL OR (length(submission_id) BETWEEN 30 AND 31))),
    operator_name TEXT NOT NULL COLLATE BINARY,
    operator_docflow_id TEXT NOT NULL COLLATE BINARY,
    state TEXT NOT NULL COLLATE BINARY CHECK (state IN ('QUEUED','SENT','DELIVERED_OPERATOR','RECEIVED_FNS','ACCEPTED','REJECTED','CLARIFICATION_REQUESTED')),
    updated_at_ms INTEGER NOT NULL,
    PRIMARY KEY (org_id, id),
    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, submission_id) REFERENCES ru_tax_submission_outbox (org_id, id) ON DELETE RESTRICT
) STRICT;
CREATE UNIQUE INDEX IF NOT EXISTS ru_tks_operator_flow_uq ON ru_tks_docflow (org_id, operator_name, operator_docflow_id);
CREATE TABLE IF NOT EXISTS ru_tks_demand (
    id TEXT NOT NULL COLLATE BINARY CHECK (length(id) BETWEEN 30 AND 31),
    org_id TEXT NOT NULL COLLATE BINARY CHECK (length(org_id) BETWEEN 30 AND 31),
    docflow_id TEXT NOT NULL COLLATE BINARY CHECK (length(docflow_id) BETWEEN 30 AND 31),
    demand_number TEXT NOT NULL COLLATE BINARY,
    form_knd TEXT NOT NULL COLLATE BINARY CHECK (form_knd = '1165050'),
    article TEXT NOT NULL COLLATE BINARY CHECK (article IN ('88.3','93.1','93')),
    delivered_on TEXT NOT NULL COLLATE BINARY CHECK (length(delivered_on) = 10 AND date(delivered_on, '+0 days') IS delivered_on),
    received_on TEXT NOT NULL COLLATE BINARY CHECK (length(received_on) = 10 AND date(received_on, '+0 days') IS received_on AND received_on >= delivered_on),
    receipt_due_on TEXT NOT NULL COLLATE BINARY CHECK (length(receipt_due_on) = 10 AND date(receipt_due_on, '+0 days') IS receipt_due_on AND receipt_due_on > delivered_on),
    answer_due_on TEXT NOT NULL COLLATE BINARY CHECK (length(answer_due_on) = 10 AND date(answer_due_on, '+0 days') IS answer_due_on AND answer_due_on > received_on),
    receipt_sent_at_ms INTEGER,
    fns_authority_code TEXT COLLATE BINARY CHECK (length(fns_authority_code) = 4),
    PRIMARY KEY (org_id, id),
    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, docflow_id) REFERENCES ru_tks_docflow (org_id, id) ON DELETE RESTRICT
) STRICT;
CREATE UNIQUE INDEX IF NOT EXISTS ru_tks_flow_demand_uq ON ru_tks_demand (org_id, docflow_id, demand_number);
CREATE TABLE IF NOT EXISTS ru_tks_demand_item_submission (
    id TEXT NOT NULL COLLATE BINARY CHECK (length(id) BETWEEN 30 AND 31),
    org_id TEXT NOT NULL COLLATE BINARY CHECK (length(org_id) BETWEEN 30 AND 31),
    demand_id TEXT NOT NULL COLLATE BINARY CHECK (length(demand_id) BETWEEN 30 AND 31),
    item_code TEXT NOT NULL COLLATE BINARY,
    submission_id TEXT NOT NULL COLLATE BINARY CHECK (length(submission_id) BETWEEN 30 AND 31),
    PRIMARY KEY (org_id, id),
    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, demand_id) REFERENCES ru_tks_demand (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, submission_id) REFERENCES ru_tax_submission_outbox (org_id, id) ON DELETE RESTRICT
) STRICT;
CREATE UNIQUE INDEX IF NOT EXISTS ru_tks_demand_item_submission_uq ON ru_tks_demand_item_submission (org_id, demand_id, item_code, submission_id);
CREATE TRIGGER IF NOT EXISTS trg_sqlite_worm_ru_tks_demand_item_submission_upd BEFORE UPDATE ON ru_tks_demand_item_submission BEGIN SELECT RAISE(ABORT, 'ERR_WORM_IMMUTABLE'); END;
CREATE TRIGGER IF NOT EXISTS trg_sqlite_worm_ru_tks_demand_item_submission_del BEFORE DELETE ON ru_tks_demand_item_submission BEGIN SELECT RAISE(ABORT, 'ERR_WORM_IMMUTABLE'); END;
