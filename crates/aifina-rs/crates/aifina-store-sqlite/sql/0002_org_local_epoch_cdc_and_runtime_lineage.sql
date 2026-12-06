-- =============================================================================
-- AiFina 2.0 — P2.3 SQLite 3.54 STRICT: Local Epoch, CDC Log & Receipts,
-- Crash-Atomic Digest State, Runtime Lineage, Effect Admission, Offline Sync
-- ZERO AUTOINCREMENT (L04). All tables strictly STRICT.
-- Per-table write-admission & CDC triggers across ALL tenant tables are
-- generated deterministically from `aifina-schema-gen` at build time.
-- =============================================================================

PRAGMA foreign_keys = ON;

CREATE TABLE IF NOT EXISTS sys_org_local_epoch (
    org_id                TEXT NOT NULL COLLATE BINARY PRIMARY KEY,
    active_epoch          INTEGER NOT NULL DEFAULT 1 CHECK (active_epoch >= 1),
    write_fenced          INTEGER NOT NULL DEFAULT 0 CHECK (write_fenced IN (0, 1)),
    cdc_capture_on        INTEGER NOT NULL DEFAULT 0 CHECK (cdc_capture_on IN (0, 1)),
    effect_admission_open INTEGER NOT NULL DEFAULT 1 CHECK (effect_admission_open IN (0, 1)),
    fenced_reason         TEXT COLLATE BINARY,
    updated_at            INTEGER NOT NULL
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

CREATE TABLE IF NOT EXISTS sys_migration_digest_state (
    org_id              TEXT NOT NULL COLLATE BINARY,
    job_id              TEXT NOT NULL COLLATE BINARY,
    table_name          TEXT NOT NULL COLLATE BINARY,
    row_count           INTEGER NOT NULL DEFAULT 0 CHECK (row_count >= 0),
    xor_digest_hex      TEXT NOT NULL COLLATE BINARY CHECK (length(xor_digest_hex) = 64),
    dirty_buckets_json  TEXT NOT NULL COLLATE BINARY DEFAULT '[]' CHECK (json_valid(dirty_buckets_json) = 1),
    bucket_digests_json TEXT NOT NULL COLLATE BINARY DEFAULT '{}' CHECK (json_valid(bucket_digests_json) = 1),
    updated_at_ms       INTEGER NOT NULL,
    PRIMARY KEY (org_id, job_id, table_name)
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
    last_clearance_jcs        TEXT COLLATE BINARY
        CHECK (last_clearance_jcs IS NULL OR json_valid(last_clearance_jcs) = 1),
    last_clearance_sig_hex    TEXT COLLATE BINARY
        CHECK (last_clearance_sig_hex IS NULL OR length(last_clearance_sig_hex) = 128),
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

CREATE TRIGGER IF NOT EXISTS trg_sys_runtime_lineage_require_clearance
BEFORE UPDATE ON sys_runtime_lineage
FOR EACH ROW
WHEN (OLD.fenced_read_only = 1 OR OLD.reconciliation_status <> 'CLEAN')
  AND (NEW.fenced_read_only = 0 OR NEW.reconciliation_status = 'CLEAN')
  AND (NEW.last_clearance_jcs IS NULL
       OR NEW.last_clearance_sig_hex IS NULL
       OR length(NEW.last_clearance_sig_hex) <> 128
       OR NEW.db_writer_epoch <= OLD.db_writer_epoch)
BEGIN
    SELECT RAISE(ABORT, 'AXIOMA_AUTHORITY_FENCED: clearing quarantine requires signed clearance and epoch bump');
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

CREATE TRIGGER IF NOT EXISTS trg_sqlite_effect_admission_ins
BEFORE INSERT ON sys_external_effect_intent
FOR EACH ROW
WHEN NOT EXISTS (
    SELECT 1 FROM sys_org_local_epoch e
    WHERE e.org_id = NEW.org_id
      AND e.write_fenced = 0
      AND e.effect_admission_open = 1
)
OR EXISTS (
    SELECT 1 FROM core_organization o
    WHERE o.id = NEW.org_id
      AND o.write_fence_state <> 'ACTIVE'
)
OR EXISTS (
    SELECT 1 FROM sys_runtime_lineage l
    WHERE l.org_id = NEW.org_id
      AND (l.fenced_read_only <> 0 OR l.reconciliation_status <> 'CLEAN')
)
BEGIN
    SELECT RAISE(ABORT, 'AXIOMA_PLACEMENT_FENCED: sqlite external effect admission closed');
END;

CREATE TRIGGER IF NOT EXISTS trg_sqlite_effect_admission_upd
BEFORE UPDATE ON sys_external_effect_intent
FOR EACH ROW
WHEN NOT EXISTS (
    SELECT 1 FROM sys_org_local_epoch e
    WHERE e.org_id = OLD.org_id
      AND e.write_fenced = 0
)
OR EXISTS (
    SELECT 1 FROM core_organization o
    WHERE o.id = OLD.org_id
      AND o.write_fence_state <> 'ACTIVE'
)
OR (
    NOT (OLD.state IN ('QUEUED', 'DISPATCHING') AND NEW.state IN ('SENT_EXTERNAL_RECONCILED', 'QUARANTINED_AMBIGUOUS'))
    AND (
        NOT EXISTS (
            SELECT 1 FROM sys_org_local_epoch e
            WHERE e.org_id = NEW.org_id
              AND e.write_fenced = 0
              AND e.effect_admission_open = 1
        )
        OR EXISTS (
            SELECT 1 FROM sys_runtime_lineage l
            WHERE l.org_id = NEW.org_id
              AND (l.fenced_read_only <> 0 OR l.reconciliation_status <> 'CLEAN')
        )
    )
)
BEGIN
    SELECT RAISE(ABORT, 'AXIOMA_PLACEMENT_FENCED: sqlite external effect admission closed');
END;

CREATE TRIGGER IF NOT EXISTS trg_sqlite_effect_admission_del
BEFORE DELETE ON sys_external_effect_intent
FOR EACH ROW
WHEN NOT EXISTS (
    SELECT 1 FROM sys_org_local_epoch e
    WHERE e.org_id = OLD.org_id
      AND e.write_fenced = 0
      AND e.effect_admission_open = 1
)
OR EXISTS (
    SELECT 1 FROM core_organization o
    WHERE o.id = OLD.org_id
      AND o.write_fence_state <> 'ACTIVE'
)
OR EXISTS (
    SELECT 1 FROM sys_runtime_lineage l
    WHERE l.org_id = OLD.org_id
      AND (l.fenced_read_only <> 0 OR l.reconciliation_status <> 'CLEAN')
)
BEGIN
    SELECT RAISE(ABORT, 'AXIOMA_PLACEMENT_FENCED: sqlite sys_external_effect_intent DELETE denied');
END;

-- Portable Data Plane operational tables (full schema parity with PG 19 for lossless migration)
CREATE TABLE IF NOT EXISTS sys_outbox (
    event_id       TEXT NOT NULL COLLATE BINARY PRIMARY KEY,
    org_id         TEXT NOT NULL COLLATE BINARY,
    topic          TEXT NOT NULL COLLATE BINARY,
    payload_jcs    TEXT NOT NULL COLLATE BINARY CHECK (json_valid(payload_jcs) = 1),
    status         TEXT NOT NULL COLLATE BINARY DEFAULT 'PENDING'
        CHECK (status IN ('PENDING', 'DISPATCHING', 'SENT', 'DEAD_LETTER')),
    occurred_at_ms INTEGER NOT NULL,
    created_at_ms  INTEGER NOT NULL,
    tx_xid         TEXT NOT NULL COLLATE BINARY DEFAULT '0'
) STRICT;

CREATE INDEX IF NOT EXISTS idx_sqlite_sys_outbox_pending
    ON sys_outbox (org_id, status, event_id);

CREATE TABLE IF NOT EXISTS sync_entity_changelog (
    org_id            TEXT NOT NULL COLLATE BINARY,
    entity_table      TEXT NOT NULL COLLATE BINARY,
    id                TEXT NOT NULL COLLATE BINARY,
    server_commit_seq INTEGER NOT NULL,
    op_kind           TEXT NOT NULL COLLATE BINARY
        CHECK (op_kind IN ('UPSERT', 'SUPERSEDE', 'TOMBSTONE_DRAFT', 'POSTED_SEAL')),
    row_version       INTEGER NOT NULL CHECK (row_version >= 1),
    payload_jcs       TEXT NOT NULL COLLATE BINARY CHECK (json_valid(payload_jcs) = 1),
    updated_at_ms     INTEGER NOT NULL,
    PRIMARY KEY (org_id, id)
) STRICT;

CREATE INDEX IF NOT EXISTS idx_sqlite_sync_entity_changelog_cursor
    ON sync_entity_changelog (org_id, server_commit_seq ASC, id ASC);

CREATE TABLE IF NOT EXISTS custody_blob (
    org_id                  TEXT NOT NULL COLLATE BINARY,
    blob_ref                TEXT NOT NULL COLLATE BINARY,
    sha256_hex              TEXT NOT NULL COLLATE BINARY,
    content_type            TEXT NOT NULL COLLATE BINARY,
    size_bytes              INTEGER NOT NULL CHECK (size_bytes >= 0),
    payload_bytes           TEXT NOT NULL COLLATE BINARY,
    hold_mode               TEXT COLLATE BINARY
        CHECK (hold_mode IS NULL OR hold_mode IN ('WORM_RETENTION', 'LEGAL_HOLD')),
    retain_until_epoch_secs INTEGER,
    created_at              TEXT NOT NULL COLLATE BINARY,
    PRIMARY KEY (org_id, blob_ref)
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
