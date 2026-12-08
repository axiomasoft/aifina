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
