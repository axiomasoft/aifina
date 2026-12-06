-- =============================================================================
-- AiFina 2.0 — P2.3 SQLite 3.54 STRICT: Local Epoch, CDC Log, Runtime Lineage,
-- Offline Sync (cursor, outbox, inbox, cas_upload_queue, conflict_archive)
-- ZERO AUTOINCREMENT (L04). All tables strictly STRICT.
-- =============================================================================

PRAGMA foreign_keys = ON;

CREATE TABLE IF NOT EXISTS sys_org_local_epoch (
    org_id          TEXT NOT NULL COLLATE BINARY PRIMARY KEY,
    active_epoch    INTEGER NOT NULL DEFAULT 1 CHECK (active_epoch >= 1),
    write_fenced    INTEGER NOT NULL DEFAULT 0 CHECK (write_fenced IN (0, 1)),
    cdc_capture_on  INTEGER NOT NULL DEFAULT 0 CHECK (cdc_capture_on IN (0, 1)),
    fenced_reason   TEXT COLLATE BINARY,
    updated_at      INTEGER NOT NULL
) STRICT;

-- Monotonic 64-bit INTEGER PRIMARY KEY without AUTOINCREMENT (L04)
CREATE TABLE IF NOT EXISTS sys_migration_cdc_log (
    cdc_seq             INTEGER PRIMARY KEY,
    org_id              TEXT NOT NULL COLLATE BINARY,
    table_name          TEXT NOT NULL COLLATE BINARY,
    op_kind             TEXT NOT NULL COLLATE BINARY CHECK (op_kind IN ('I', 'U', 'D')),
    pk_tuple_jcs        TEXT NOT NULL COLLATE BINARY CHECK (json_valid(pk_tuple_jcs) = 1),
    row_payload_jcs     TEXT COLLATE BINARY CHECK (row_payload_jcs IS NULL OR json_valid(row_payload_jcs) = 1),
    old_row_payload_jcs TEXT COLLATE BINARY CHECK (old_row_payload_jcs IS NULL OR json_valid(old_row_payload_jcs) = 1),
    recorded_at         INTEGER NOT NULL,
    applied_at          INTEGER
) STRICT;

CREATE INDEX IF NOT EXISTS idx_sqlite_cdc_log_seq
    ON sys_migration_cdc_log (org_id, cdc_seq ASC);

CREATE INDEX IF NOT EXISTS idx_sqlite_cdc_log_unapplied
    ON sys_migration_cdc_log (org_id, cdc_seq ASC)
    WHERE applied_at IS NULL;

CREATE TABLE IF NOT EXISTS sys_migration_cdc_receipt (
    org_id        TEXT NOT NULL COLLATE BINARY,
    job_id        TEXT NOT NULL COLLATE BINARY,
    cdc_seq       INTEGER NOT NULL,
    applied_at_ms INTEGER NOT NULL,
    PRIMARY KEY (org_id, job_id, cdc_seq)
) STRICT;

CREATE TABLE IF NOT EXISTS sys_runtime_lineage (
    org_id                    TEXT NOT NULL COLLATE BINARY PRIMARY KEY,
    origin_lineage_id         TEXT NOT NULL COLLATE BINARY,
    lineage_id                TEXT NOT NULL COLLATE BINARY,
    db_writer_epoch           INTEGER NOT NULL DEFAULT 1 CHECK (db_writer_epoch >= 1),
    last_external_effect_seq  INTEGER NOT NULL DEFAULT 0 CHECK (last_external_effect_seq >= 0),
    high_water_hlc            TEXT NOT NULL COLLATE BINARY DEFAULT '0',
    fenced_read_only          INTEGER NOT NULL DEFAULT 0 CHECK (fenced_read_only IN (0, 1)),
    reconciliation_status     TEXT NOT NULL COLLATE BINARY DEFAULT 'CLEAN'
        CHECK (reconciliation_status IN ('CLEAN', 'FENCED_RECONCILIATION_MODE', 'CLONED_INSTANCE_READ_ONLY')),
    updated_at                INTEGER NOT NULL
) STRICT;

CREATE TRIGGER IF NOT EXISTS trg_sys_runtime_lineage_immutable_origin
BEFORE UPDATE ON sys_runtime_lineage
FOR EACH ROW
WHEN NEW.origin_lineage_id <> OLD.origin_lineage_id
BEGIN
    SELECT RAISE(ABORT, 'ERR_ORIGIN_LINEAGE_IMMUTABLE: origin_lineage_id cannot be mutated');
END;

CREATE TRIGGER IF NOT EXISTS trg_sys_runtime_lineage_monotonic_epoch
BEFORE UPDATE ON sys_runtime_lineage
FOR EACH ROW
WHEN NEW.db_writer_epoch < OLD.db_writer_epoch
  OR NEW.last_external_effect_seq < OLD.last_external_effect_seq
BEGIN
    SELECT RAISE(ABORT, 'ERR_WRITER_EPOCH_ROLLBACK: lineage epochs are strictly monotonic');
END;

CREATE TABLE IF NOT EXISTS sys_external_effect_intent (
    org_id               TEXT NOT NULL COLLATE BINARY,
    cmd_id               TEXT NOT NULL COLLATE BINARY,
    idempotency_key      TEXT NOT NULL COLLATE BINARY,
    effect_seq           INTEGER NOT NULL CHECK (effect_seq >= 1),
    placement_epoch      INTEGER NOT NULL CHECK (placement_epoch >= 1),
    writer_epoch         INTEGER NOT NULL CHECK (writer_epoch >= 1),
    gateway_kind         TEXT NOT NULL COLLATE BINARY,
    payload_jcs          TEXT NOT NULL COLLATE BINARY CHECK (json_valid(payload_jcs) = 1),
    state                TEXT NOT NULL COLLATE BINARY
        CHECK (state IN ('QUEUED', 'DISPATCHING', 'SENT', 'SENT_EXTERNAL_RECONCILED', 'QUARANTINED_AMBIGUOUS')),
    external_receipt_ref TEXT COLLATE BINARY,
    updated_at_ms        INTEGER NOT NULL,
    PRIMARY KEY (org_id, cmd_id),
    UNIQUE (org_id, idempotency_key)
) STRICT;

-- Offline-First Sync tables (Material #23 §2.1)
CREATE TABLE IF NOT EXISTS sys_tenant_sync_seq (
    org_id               TEXT NOT NULL COLLATE BINARY PRIMARY KEY,
    last_commit_seq      INTEGER NOT NULL DEFAULT 0 CHECK (last_commit_seq >= 0)
) STRICT;

CREATE TABLE IF NOT EXISTS sync_cursor (
    org_id               TEXT NOT NULL COLLATE BINARY PRIMARY KEY,
    mode                 TEXT NOT NULL CHECK (mode IN ('STANDALONE', 'CLOUD_REPLICA', 'READ_ONLY_FENCED')),
    placement_epoch      INTEGER NOT NULL CHECK (placement_epoch >= 1),
    writer_epoch         INTEGER NOT NULL DEFAULT 1 CHECK (writer_epoch >= 1),
    server_commit_seq    INTEGER NOT NULL DEFAULT 0,
    last_entity_id       TEXT NOT NULL COLLATE BINARY DEFAULT '',
    last_synced_at_ms    INTEGER NOT NULL DEFAULT 0
) STRICT;

CREATE TABLE IF NOT EXISTS cas_upload_queue (
    org_id               TEXT NOT NULL COLLATE BINARY,
    blake3_hex           TEXT NOT NULL COLLATE BINARY,
    local_vault_relpath  TEXT NOT NULL,
    total_bytes          INTEGER NOT NULL CHECK (total_bytes >= 0),
    confirmed_offset     INTEGER NOT NULL DEFAULT 0 CHECK (confirmed_offset >= 0),
    mime_type            TEXT NOT NULL,
    status               TEXT NOT NULL CHECK (status IN ('PENDING', 'UPLOADING', 'UPLOADED', 'FAILED_QUARANTINE')),
    PRIMARY KEY (org_id, blake3_hex)
) STRICT;

CREATE TABLE IF NOT EXISTS sync_outbox (
    org_id                   TEXT NOT NULL COLLATE BINARY,
    outbox_seq               INTEGER NOT NULL,
    idempotency_key          TEXT NOT NULL COLLATE BINARY UNIQUE,
    command_type             TEXT NOT NULL CHECK (command_type IN (
                                 'UPSERT_DRAFT', 'DELETE_DRAFT', 'REQUEST_POST', 'UPSERT_REF_REQUEST'
                             )),
    target_entity_id         TEXT NOT NULL COLLATE BINARY,
    expected_lock_version    INTEGER,
    required_cas_digests     TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(required_cas_digests) = 1),
    command_payload_jcs      TEXT NOT NULL CHECK (json_valid(command_payload_jcs) = 1),
    payload_blake3           TEXT NOT NULL COLLATE BINARY,
    status                   TEXT NOT NULL CHECK (status IN (
                                 'QUEUED', 'AWAITING_CAS', 'IN_FLIGHT', 'ACKED', 'CONFLICT_FORKED', 'REJECTED_DOMAIN'
                             )),
    retry_count              INTEGER NOT NULL DEFAULT 0,
    last_error_code          TEXT,
    created_at_ms            INTEGER NOT NULL,
    PRIMARY KEY (org_id, outbox_seq)
) STRICT;

CREATE TABLE IF NOT EXISTS sync_inbox (
    org_id                   TEXT NOT NULL COLLATE BINARY,
    server_commit_seq        INTEGER NOT NULL,
    entity_table             TEXT NOT NULL COLLATE BINARY,
    entity_id                TEXT NOT NULL COLLATE BINARY,
    op_kind                  TEXT NOT NULL CHECK (op_kind IN ('UPSERT', 'SUPERSEDE', 'TOMBSTONE_DRAFT', 'POSTED_SEAL')),
    row_version              INTEGER NOT NULL,
    payload_jcs              TEXT NOT NULL CHECK (json_valid(payload_jcs) = 1),
    applied_at_ms            INTEGER NOT NULL,
    PRIMARY KEY (org_id, server_commit_seq, entity_table, entity_id)
) STRICT;

CREATE TABLE IF NOT EXISTS sync_conflict_archive (
    org_id                   TEXT NOT NULL COLLATE BINARY,
    conflict_id              TEXT NOT NULL COLLATE BINARY PRIMARY KEY,
    idempotency_key          TEXT NOT NULL COLLATE BINARY,
    target_entity_id         TEXT NOT NULL COLLATE BINARY,
    local_draft_jcs          TEXT NOT NULL CHECK (json_valid(local_draft_jcs) = 1),
    server_authoritative_jcs TEXT NOT NULL CHECK (json_valid(server_authoritative_jcs) = 1),
    forked_draft_id          TEXT COLLATE BINARY,
    resolved                 INTEGER NOT NULL DEFAULT 0 CHECK (resolved IN (0, 1)),
    detected_at_ms           INTEGER NOT NULL
) STRICT;

-- Write-admission triggers on SQLite baseline domain tables (missing or fenced state denies write!)
CREATE TRIGGER IF NOT EXISTS trg_doc_document_write_admission_ins
BEFORE INSERT ON doc_document
FOR EACH ROW
WHEN NOT EXISTS (
    SELECT 1
    FROM core_organization o
    JOIN sys_org_local_epoch e ON e.org_id = o.id
    JOIN sys_runtime_lineage l ON l.org_id = o.id
    WHERE o.id = NEW.org_id
      AND o.write_fence_state = 'ACTIVE'
      AND e.write_fenced = 0
      AND e.active_epoch = o.placement_epoch
      AND l.fenced_read_only = 0
      AND l.reconciliation_status = 'CLEAN'
)
BEGIN
    SELECT RAISE(ABORT, 'AXIOMA_PLACEMENT_FENCED: sqlite write admission denied');
END;

CREATE TRIGGER IF NOT EXISTS trg_doc_document_write_admission_upd
BEFORE UPDATE ON doc_document
FOR EACH ROW
WHEN NOT EXISTS (
    SELECT 1
    FROM core_organization o
    JOIN sys_org_local_epoch e ON e.org_id = o.id
    JOIN sys_runtime_lineage l ON l.org_id = o.id
    WHERE o.id = OLD.org_id
      AND o.write_fence_state = 'ACTIVE'
      AND e.write_fenced = 0
      AND e.active_epoch = o.placement_epoch
      AND l.fenced_read_only = 0
      AND l.reconciliation_status = 'CLEAN'
)
BEGIN
    SELECT RAISE(ABORT, 'AXIOMA_PLACEMENT_FENCED: sqlite write admission denied');
END;

CREATE TRIGGER IF NOT EXISTS trg_doc_document_write_admission_del
BEFORE DELETE ON doc_document
FOR EACH ROW
WHEN NOT EXISTS (
    SELECT 1
    FROM core_organization o
    JOIN sys_org_local_epoch e ON e.org_id = o.id
    JOIN sys_runtime_lineage l ON l.org_id = o.id
    WHERE o.id = OLD.org_id
      AND o.write_fence_state = 'ACTIVE'
      AND e.write_fenced = 0
      AND e.active_epoch = o.placement_epoch
      AND l.fenced_read_only = 0
      AND l.reconciliation_status = 'CLEAN'
)
BEGIN
    SELECT RAISE(ABORT, 'AXIOMA_PLACEMENT_FENCED: sqlite write admission denied');
END;

-- CDC triggers on doc_document (and doc_line, fin_journal_entry, fin_journal_line, fin_entry_seal)
CREATE TRIGGER IF NOT EXISTS trg_doc_document_cdc_ins
AFTER INSERT ON doc_document
FOR EACH ROW
WHEN EXISTS (SELECT 1 FROM sys_org_local_epoch e WHERE e.org_id = NEW.org_id AND e.cdc_capture_on = 1)
BEGIN
    INSERT INTO sys_migration_cdc_log (
        org_id, table_name, op_kind, pk_tuple_jcs, row_payload_jcs, old_row_payload_jcs, recorded_at
    ) VALUES (
        NEW.org_id,
        'doc_document',
        'I',
        json_object('org_id', NEW.org_id, 'id', NEW.id),
        json_object(
            'id', NEW.id, 'org_id', NEW.org_id, 'created_at', CAST(NEW.created_at AS TEXT),
            'doc_type', NEW.doc_type, 'doc_number', NEW.doc_number,
            'doc_date', CAST(NEW.doc_date AS TEXT), 'economic_date', NEW.economic_date,
            'party_id', NEW.party_id, 'contract_id', NEW.contract_id, 'direction_id', NEW.direction_id,
            'status', NEW.status, 'currency', NEW.currency,
            'total_minor', CAST(NEW.total_minor AS TEXT), 'total_tax_minor', CAST(NEW.total_tax_minor AS TEXT),
            'tax_calculation_id', NEW.tax_calculation_id, 'origin', NEW.origin,
            'ext', NEW.ext, 'posted_at', CASE WHEN NEW.posted_at IS NULL THEN NULL ELSE CAST(NEW.posted_at AS TEXT) END,
            'posted_by', NEW.posted_by
        ),
        NULL,
        CAST((unixepoch('subsec') * 1000) AS INTEGER)
    );
END;

CREATE TRIGGER IF NOT EXISTS trg_doc_document_cdc_upd
AFTER UPDATE ON doc_document
FOR EACH ROW
WHEN EXISTS (SELECT 1 FROM sys_org_local_epoch e WHERE e.org_id = NEW.org_id AND e.cdc_capture_on = 1)
BEGIN
    INSERT INTO sys_migration_cdc_log (
        org_id, table_name, op_kind, pk_tuple_jcs, row_payload_jcs, old_row_payload_jcs, recorded_at
    ) VALUES (
        NEW.org_id,
        'doc_document',
        'U',
        json_object('org_id', NEW.org_id, 'id', NEW.id),
        json_object(
            'id', NEW.id, 'org_id', NEW.org_id, 'created_at', CAST(NEW.created_at AS TEXT),
            'doc_type', NEW.doc_type, 'doc_number', NEW.doc_number,
            'doc_date', CAST(NEW.doc_date AS TEXT), 'economic_date', NEW.economic_date,
            'party_id', NEW.party_id, 'contract_id', NEW.contract_id, 'direction_id', NEW.direction_id,
            'status', NEW.status, 'currency', NEW.currency,
            'total_minor', CAST(NEW.total_minor AS TEXT), 'total_tax_minor', CAST(NEW.total_tax_minor AS TEXT),
            'tax_calculation_id', NEW.tax_calculation_id, 'origin', NEW.origin,
            'ext', NEW.ext, 'posted_at', CASE WHEN NEW.posted_at IS NULL THEN NULL ELSE CAST(NEW.posted_at AS TEXT) END,
            'posted_by', NEW.posted_by
        ),
        json_object(
            'id', OLD.id, 'org_id', OLD.org_id, 'created_at', CAST(OLD.created_at AS TEXT),
            'doc_type', OLD.doc_type, 'doc_number', OLD.doc_number,
            'doc_date', CAST(OLD.doc_date AS TEXT), 'economic_date', OLD.economic_date,
            'party_id', OLD.party_id, 'contract_id', OLD.contract_id, 'direction_id', OLD.direction_id,
            'status', OLD.status, 'currency', OLD.currency,
            'total_minor', CAST(OLD.total_minor AS TEXT), 'total_tax_minor', CAST(OLD.total_tax_minor AS TEXT),
            'tax_calculation_id', OLD.tax_calculation_id, 'origin', OLD.origin,
            'ext', OLD.ext, 'posted_at', CASE WHEN OLD.posted_at IS NULL THEN NULL ELSE CAST(OLD.posted_at AS TEXT) END,
            'posted_by', OLD.posted_by
        ),
        CAST((unixepoch('subsec') * 1000) AS INTEGER)
    );
END;

CREATE TRIGGER IF NOT EXISTS trg_doc_document_cdc_del
AFTER DELETE ON doc_document
FOR EACH ROW
WHEN EXISTS (SELECT 1 FROM sys_org_local_epoch e WHERE e.org_id = OLD.org_id AND e.cdc_capture_on = 1)
BEGIN
    INSERT INTO sys_migration_cdc_log (
        org_id, table_name, op_kind, pk_tuple_jcs, row_payload_jcs, old_row_payload_jcs, recorded_at
    ) VALUES (
        OLD.org_id,
        'doc_document',
        'D',
        json_object('org_id', OLD.org_id, 'id', OLD.id),
        NULL,
        json_object(
            'id', OLD.id, 'org_id', OLD.org_id, 'created_at', CAST(OLD.created_at AS TEXT),
            'doc_type', OLD.doc_type, 'doc_number', OLD.doc_number,
            'doc_date', CAST(OLD.doc_date AS TEXT), 'economic_date', OLD.economic_date,
            'party_id', OLD.party_id, 'contract_id', OLD.contract_id, 'direction_id', OLD.direction_id,
            'status', OLD.status, 'currency', OLD.currency,
            'total_minor', CAST(OLD.total_minor AS TEXT), 'total_tax_minor', CAST(OLD.total_tax_minor AS TEXT),
            'tax_calculation_id', OLD.tax_calculation_id, 'origin', OLD.origin,
            'ext', OLD.ext, 'posted_at', CASE WHEN OLD.posted_at IS NULL THEN NULL ELSE CAST(OLD.posted_at AS TEXT) END,
            'posted_by', OLD.posted_by
        ),
        CAST((unixepoch('subsec') * 1000) AS INTEGER)
    );
END;

-- Write-admission & CDC triggers for doc_line, fin_entry_seal, fin_journal_entry, fin_journal_line
CREATE TRIGGER IF NOT EXISTS trg_doc_line_write_admission_ins
BEFORE INSERT ON doc_line
FOR EACH ROW
WHEN NOT EXISTS (
    SELECT 1 FROM core_organization o
    JOIN sys_org_local_epoch e ON e.org_id = o.id
    JOIN sys_runtime_lineage l ON l.org_id = o.id
    WHERE o.id = NEW.org_id AND o.write_fence_state = 'ACTIVE'
      AND e.write_fenced = 0 AND e.active_epoch = o.placement_epoch
      AND l.fenced_read_only = 0 AND l.reconciliation_status = 'CLEAN'
)
BEGIN
    SELECT RAISE(ABORT, 'AXIOMA_PLACEMENT_FENCED: sqlite doc_line write admission denied');
END;

CREATE TRIGGER IF NOT EXISTS trg_fin_entry_seal_write_admission_ins
BEFORE INSERT ON fin_entry_seal
FOR EACH ROW
WHEN NOT EXISTS (
    SELECT 1 FROM core_organization o
    JOIN sys_org_local_epoch e ON e.org_id = o.id
    JOIN sys_runtime_lineage l ON l.org_id = o.id
    WHERE o.id = NEW.org_id AND o.write_fence_state = 'ACTIVE'
      AND e.write_fenced = 0 AND e.active_epoch = o.placement_epoch
      AND l.fenced_read_only = 0 AND l.reconciliation_status = 'CLEAN'
)
BEGIN
    SELECT RAISE(ABORT, 'AXIOMA_PLACEMENT_FENCED: sqlite fin_entry_seal write admission denied');
END;

CREATE TRIGGER IF NOT EXISTS trg_fin_journal_entry_write_admission_ins
BEFORE INSERT ON fin_journal_entry
FOR EACH ROW
WHEN NOT EXISTS (
    SELECT 1 FROM core_organization o
    JOIN sys_org_local_epoch e ON e.org_id = o.id
    JOIN sys_runtime_lineage l ON l.org_id = o.id
    WHERE o.id = NEW.org_id AND o.write_fence_state = 'ACTIVE'
      AND e.write_fenced = 0 AND e.active_epoch = o.placement_epoch
      AND l.fenced_read_only = 0 AND l.reconciliation_status = 'CLEAN'
)
BEGIN
    SELECT RAISE(ABORT, 'AXIOMA_PLACEMENT_FENCED: sqlite fin_journal_entry write admission denied');
END;

CREATE TRIGGER IF NOT EXISTS trg_fin_journal_line_write_admission_ins
BEFORE INSERT ON fin_journal_line
FOR EACH ROW
WHEN NOT EXISTS (
    SELECT 1 FROM core_organization o
    JOIN sys_org_local_epoch e ON e.org_id = o.id
    JOIN sys_runtime_lineage l ON l.org_id = o.id
    WHERE o.id = NEW.org_id AND o.write_fence_state = 'ACTIVE'
      AND e.write_fenced = 0 AND e.active_epoch = o.placement_epoch
      AND l.fenced_read_only = 0 AND l.reconciliation_status = 'CLEAN'
)
BEGIN
    SELECT RAISE(ABORT, 'AXIOMA_PLACEMENT_FENCED: sqlite fin_journal_line write admission denied');
END;

CREATE TRIGGER IF NOT EXISTS trg_fin_journal_entry_cdc_ins
AFTER INSERT ON fin_journal_entry
FOR EACH ROW
WHEN EXISTS (SELECT 1 FROM sys_org_local_epoch e WHERE e.org_id = NEW.org_id AND e.cdc_capture_on = 1)
BEGIN
    INSERT INTO sys_migration_cdc_log (
        org_id, table_name, op_kind, pk_tuple_jcs, row_payload_jcs, old_row_payload_jcs, recorded_at
    ) VALUES (
        NEW.org_id, 'fin_journal_entry', 'I',
        json_object('org_id', NEW.org_id, 'id', NEW.id),
        json_object(
            'id', NEW.id, 'org_id', NEW.org_id, 'created_at', CAST(NEW.created_at AS TEXT),
            'seal_entry_id', NEW.seal_entry_id, 'document_id', NEW.document_id,
            'book_code', NEW.book_code, 'occurred_on', NEW.occurred_on,
            'posting_period', NEW.posting_period, 'posted_at', CAST(NEW.posted_at AS TEXT),
            'description', NEW.description, 'reversal_of_id', NEW.reversal_of_id,
            'entry_kind', NEW.entry_kind,
            'is_red_storno', CASE WHEN NEW.is_red_storno = 1 THEN json('true') ELSE json('false') END,
            'posted_by', NEW.posted_by, 'functional_currency', NEW.functional_currency
        ),
        NULL,
        CAST((unixepoch('subsec') * 1000) AS INTEGER)
    );
END;

CREATE TRIGGER IF NOT EXISTS trg_fin_journal_line_cdc_ins
AFTER INSERT ON fin_journal_line
FOR EACH ROW
WHEN EXISTS (SELECT 1 FROM sys_org_local_epoch e WHERE e.org_id = NEW.org_id AND e.cdc_capture_on = 1)
BEGIN
    INSERT INTO sys_migration_cdc_log (
        org_id, table_name, op_kind, pk_tuple_jcs, row_payload_jcs, old_row_payload_jcs, recorded_at
    ) VALUES (
        NEW.org_id, 'fin_journal_line', 'I',
        json_object('org_id', NEW.org_id, 'id', NEW.id),
        json_object(
            'id', NEW.id, 'org_id', NEW.org_id, 'created_at', CAST(NEW.created_at AS TEXT),
            'entry_id', NEW.entry_id, 'book_code', NEW.book_code,
            'line_no', CAST(NEW.line_no AS TEXT), 'side', NEW.side,
            'account_version_id', NEW.account_version_id,
            'amount_minor', CAST(NEW.amount_minor AS TEXT), 'currency', NEW.currency,
            'base_amount_minor', CAST(NEW.base_amount_minor AS TEXT),
            'qty_micro', CAST(NEW.qty_micro AS TEXT),
            'article_id', NEW.article_id, 'direction_id', NEW.direction_id,
            'party_id', NEW.party_id, 'storno_of_line_id', NEW.storno_of_line_id,
            'is_red_storno', CASE WHEN NEW.is_red_storno = 1 THEN json('true') ELSE json('false') END,
            'is_sensitive_entry', CASE WHEN NEW.is_sensitive_entry = 1 THEN json('true') ELSE json('false') END
        ),
        NULL,
        CAST((unixepoch('subsec') * 1000) AS INTEGER)
    );
END;

CREATE TRIGGER IF NOT EXISTS trg_fin_entry_seal_cdc_ins
AFTER INSERT ON fin_entry_seal
FOR EACH ROW
WHEN EXISTS (SELECT 1 FROM sys_org_local_epoch e WHERE e.org_id = NEW.org_id AND e.cdc_capture_on = 1)
BEGIN
    INSERT INTO sys_migration_cdc_log (
        org_id, table_name, op_kind, pk_tuple_jcs, row_payload_jcs, old_row_payload_jcs, recorded_at
    ) VALUES (
        NEW.org_id, 'fin_entry_seal', 'I',
        json_object('org_id', NEW.org_id, 'entry_id', NEW.entry_id),
        json_object(
            'org_id', NEW.org_id, 'entry_id', NEW.entry_id,
            'sealed_at', CAST(NEW.sealed_at AS TEXT)
        ),
        NULL,
        CAST((unixepoch('subsec') * 1000) AS INTEGER)
    );
END;
