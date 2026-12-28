-- SQLite STRICT guards for append-only TKS receipt history and discrepancy records.

CREATE INDEX IF NOT EXISTS ru_tks_receipt_event_docflow_idx
    ON ru_tks_receipt_event (org_id, docflow_id, occurred_at_ms, recorded_at_ms);

CREATE INDEX IF NOT EXISTS ru_tks_receipt_event_submission_idx
    ON ru_tks_receipt_event (org_id, submission_id, evidence_status);

CREATE INDEX IF NOT EXISTS ru_tks_receipt_discrepancy_docflow_idx
    ON ru_tks_receipt_discrepancy (org_id, docflow_id, recorded_at_ms);

DROP TRIGGER IF EXISTS trg_sqlite_tks_receipt_event_guard;
CREATE TRIGGER trg_sqlite_tks_receipt_event_guard
BEFORE INSERT ON ru_tks_receipt_event FOR EACH ROW
BEGIN
    SELECT RAISE(ABORT, 'ERR_TKS_DOCFLOW_NOT_FOUND')
    WHERE NOT EXISTS (
        SELECT 1 FROM ru_tks_docflow d
        WHERE d.org_id = NEW.org_id AND d.id = NEW.docflow_id
    );
    SELECT RAISE(ABORT, 'ERR_TKS_DOCFLOW_SCOPE_MISMATCH')
    WHERE EXISTS (
        SELECT 1 FROM ru_tks_docflow d
        WHERE d.org_id = NEW.org_id AND d.id = NEW.docflow_id
          AND (
              d.operator_name <> NEW.operator_name
              OR d.operator_docflow_id <> NEW.operator_docflow_id
          )
    );
    SELECT RAISE(ABORT, 'ERR_TKS_DOCFLOW_SUBMISSION_MISMATCH')
    WHERE EXISTS (
        SELECT 1 FROM ru_tks_docflow d
        WHERE d.org_id = NEW.org_id AND d.id = NEW.docflow_id
          AND d.submission_id IS NOT NULL
          AND NEW.submission_id IS NOT d.submission_id
    );
    SELECT RAISE(ABORT, 'ERR_TKS_SUBMISSION_NOT_FOUND')
    WHERE NEW.submission_id IS NOT NULL
      AND NOT EXISTS (
          SELECT 1 FROM ru_tax_submission_outbox s
          WHERE s.org_id = NEW.org_id AND s.id = NEW.submission_id
      );
    SELECT RAISE(ABORT, 'ERR_TKS_SUBMISSION_SNAPSHOT_MISMATCH')
    WHERE NEW.submission_id IS NOT NULL AND NEW.snapshot_id IS NOT NULL
      AND EXISTS (
          SELECT 1 FROM ru_tax_submission_outbox s
          WHERE s.org_id = NEW.org_id AND s.id = NEW.submission_id
            AND s.snapshot_id <> NEW.snapshot_id
      );
    SELECT RAISE(ABORT, 'ERR_TKS_SUBMISSION_RECIPIENT_MISMATCH')
    WHERE NEW.submission_id IS NOT NULL AND NEW.fns_authority_code IS NOT NULL
      AND EXISTS (
          SELECT 1 FROM ru_tax_submission_outbox s
          WHERE s.org_id = NEW.org_id AND s.id = NEW.submission_id
            AND s.fns_authority_code <> NEW.fns_authority_code
      );
    SELECT RAISE(ABORT, 'ERR_TKS_TERMINAL_CONFLICT')
    WHERE NEW.evidence_status = 'CONFIRMED_EVIDENCE'
      AND NEW.stage IN ('ACCEPTED', 'REJECTED')
      AND EXISTS (
          SELECT 1 FROM ru_tks_receipt_event e
          WHERE e.org_id = NEW.org_id
            AND e.docflow_id = NEW.docflow_id
            AND e.evidence_status = 'CONFIRMED_EVIDENCE'
            AND e.stage IN ('ACCEPTED', 'REJECTED')
            AND e.stage <> NEW.stage
      );
END;

DROP TRIGGER IF EXISTS trg_sqlite_tks_receipt_discrepancy_guard;
CREATE TRIGGER trg_sqlite_tks_receipt_discrepancy_guard
BEFORE INSERT ON ru_tks_receipt_discrepancy FOR EACH ROW
BEGIN
    SELECT RAISE(ABORT, 'ERR_TKS_DOCFLOW_NOT_FOUND')
    WHERE NEW.docflow_id IS NOT NULL AND NOT EXISTS (
        SELECT 1 FROM ru_tks_docflow d
        WHERE d.org_id = NEW.org_id AND d.id = NEW.docflow_id
    );
    SELECT RAISE(ABORT, 'ERR_TKS_SUBMISSION_NOT_FOUND')
    WHERE NEW.submission_id IS NOT NULL AND NOT EXISTS (
        SELECT 1 FROM ru_tax_submission_outbox s
        WHERE s.org_id = NEW.org_id AND s.id = NEW.submission_id
    );
END;

-- Safe read-only view: legacy raw_state never becomes confirmed_terminal_stage without evidence.
CREATE VIEW IF NOT EXISTS ru_tks_docflow_effective_view AS
SELECT
    d.org_id,
    d.id AS docflow_id,
    d.submission_id,
    s.snapshot_id,
    s.fns_authority_code,
    d.operator_name,
    d.operator_docflow_id,
    d.state AS raw_state,
    (
        SELECT e.stage
          FROM ru_tks_receipt_event e
         WHERE e.org_id = d.org_id
           AND e.docflow_id = d.id
           AND e.evidence_status = 'CONFIRMED_EVIDENCE'
           AND e.stage IN ('ACCEPTED', 'REJECTED')
           AND e.evidence_sha256 IS NOT NULL
           AND e.evidence_ref IS NOT NULL
           AND (e.submission_id IS NULL OR (e.snapshot_id IS NOT NULL AND e.fns_authority_code IS NOT NULL))
         ORDER BY e.occurred_at_ms ASC, e.recorded_at_ms ASC, e.id ASC
         LIMIT 1
    ) AS confirmed_terminal_stage,
    CASE
        WHEN EXISTS (
            SELECT 1 FROM ru_tks_receipt_event e
             WHERE e.org_id = d.org_id
               AND e.docflow_id = d.id
               AND e.evidence_status = 'CONFIRMED_EVIDENCE'
               AND e.stage IN ('ACCEPTED', 'REJECTED')
               AND e.evidence_sha256 IS NOT NULL
               AND e.evidence_ref IS NOT NULL
               AND (e.submission_id IS NULL OR (e.snapshot_id IS NOT NULL AND e.fns_authority_code IS NOT NULL))
        ) THEN 'CONFIRMED_EVIDENCE'
        WHEN EXISTS (
            SELECT 1 FROM ru_tks_receipt_discrepancy x
             WHERE x.org_id = d.org_id AND x.docflow_id = d.id
        ) THEN 'CONFLICT_HOLD'
        ELSE 'UNVERIFIED_LEGACY'
    END AS evidence_status,
    (
        SELECT COUNT(*) FROM ru_tks_receipt_event e
         WHERE e.org_id = d.org_id AND e.docflow_id = d.id
           AND e.evidence_status = 'CONFIRMED_EVIDENCE'
    ) AS confirmed_event_count,
    (
        SELECT COUNT(*) FROM ru_tks_receipt_event e
         WHERE e.org_id = d.org_id AND e.docflow_id = d.id
           AND e.evidence_status = 'UNVERIFIED_LEGACY'
    ) AS legacy_event_count,
    (
        SELECT COUNT(*) FROM ru_tks_receipt_discrepancy x
         WHERE x.org_id = d.org_id AND x.docflow_id = d.id
    ) AS discrepancy_count,
    d.updated_at_ms
FROM ru_tks_docflow d
LEFT JOIN ru_tax_submission_outbox s
    ON s.org_id = d.org_id AND s.id = d.submission_id;
