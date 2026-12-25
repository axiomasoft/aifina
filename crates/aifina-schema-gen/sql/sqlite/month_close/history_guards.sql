-- SQLite STRICT guards for append-only month-close history, provenance, and late-document links.

CREATE UNIQUE INDEX IF NOT EXISTS fin_month_close_run_scope_id_uq
    ON fin_month_close_run (org_id, book_code, posting_period, id);

CREATE INDEX IF NOT EXISTS fin_month_close_attempt_run_period_idx
    ON fin_month_close_attempt_receipt (org_id, book_code, posting_period, recorded_at_ms);

CREATE INDEX IF NOT EXISTS fin_late_doc_decision_doc_part_idx
    ON fin_late_doc_date_decision (org_id, book_code, document_id, external_part_key);

DROP TRIGGER IF EXISTS trg_sqlite_month_close_attempt_guard;
CREATE TRIGGER trg_sqlite_month_close_attempt_guard
BEFORE INSERT ON fin_month_close_attempt_receipt FOR EACH ROW
BEGIN
    SELECT RAISE(ABORT, 'ERR_CLOSE_PREDECESSOR_SELF')
    WHERE NEW.superseded_run_id IS NOT NULL AND NEW.superseded_run_id = NEW.close_run_id;
    SELECT RAISE(ABORT, 'ERR_CLOSE_RUN_NOT_FOUND')
    WHERE NOT EXISTS (
        SELECT 1 FROM fin_month_close_run r
        WHERE r.org_id = NEW.org_id AND r.id = NEW.close_run_id
    );
    SELECT RAISE(ABORT, 'ERR_CLOSE_RECEIPT_RUN_MISMATCH')
    WHERE EXISTS (
        SELECT 1 FROM fin_month_close_run r
        WHERE r.org_id = NEW.org_id AND r.id = NEW.close_run_id
          AND (
              r.book_code <> NEW.book_code
              OR r.posting_period <> NEW.posting_period
              OR r.is_year_reformation <> NEW.is_year_reformation
              OR r.input_fingerprint <> NEW.financial_fingerprint
              OR r.superseded_run_id IS NOT NEW.superseded_run_id
          )
    );
    SELECT RAISE(ABORT, 'ERR_CLOSE_PREDECESSOR_MISMATCH')
    WHERE NEW.superseded_run_id IS NOT NULL
      AND NOT EXISTS (
          SELECT 1 FROM fin_month_close_run p
          WHERE p.org_id = NEW.org_id
            AND p.id = NEW.superseded_run_id
            AND p.book_code = NEW.book_code
            AND p.posting_period = NEW.posting_period
      );
    SELECT RAISE(ABORT, 'ERR_CLOSE_PREDECESSOR_INVALID_STATUS')
    WHERE NEW.origin_status = 'CONFIRMED_V2'
      AND NEW.superseded_run_id IS NOT NULL
      AND EXISTS (
          SELECT 1 FROM fin_month_close_run p
          WHERE p.org_id = NEW.org_id
            AND p.id = NEW.superseded_run_id
            AND p.status NOT IN ('SUCCEEDED', 'SUPERSEDED')
      );
END;

DROP TRIGGER IF EXISTS trg_sqlite_late_doc_posting_link_guard;
CREATE TRIGGER trg_sqlite_late_doc_posting_link_guard
BEFORE INSERT ON fin_late_doc_posting_link FOR EACH ROW
BEGIN
    SELECT RAISE(ABORT, 'ERR_LATE_DECISION_SCOPE_MISMATCH')
    WHERE NOT EXISTS (
        SELECT 1 FROM fin_late_doc_date_decision d
        WHERE d.org_id = NEW.org_id
          AND d.book_code = NEW.book_code
          AND d.document_id = NEW.document_id
          AND d.external_part_key = NEW.external_part_key
          AND d.id = NEW.decision_id
    );
    SELECT RAISE(ABORT, 'ERR_LATE_POSTING_REUSES_D1_KEY')
    WHERE EXISTS (
        SELECT 1 FROM fin_late_doc_date_decision d
        WHERE d.org_id = NEW.org_id AND d.id = NEW.decision_id
          AND d.intent_key = NEW.posting_intent_key
    );
    SELECT RAISE(ABORT, 'ERR_LATE_DECISION_DIGEST_MISMATCH')
    WHERE EXISTS (
        SELECT 1 FROM fin_late_doc_date_decision d
        WHERE d.org_id = NEW.org_id AND d.id = NEW.decision_id
          AND d.decision_digest <> NEW.decision_digest
    );
    SELECT RAISE(ABORT, 'ERR_LATE_DECISION_NOT_POSTABLE')
    WHERE EXISTS (
        SELECT 1 FROM fin_late_doc_date_decision d
        WHERE d.org_id = NEW.org_id AND d.id = NEW.decision_id
          AND d.resolution NOT IN ('admit_original_period', 'redirect_open_period')
    );
    SELECT RAISE(ABORT, 'ERR_LATE_PERIOD_MISMATCH')
    WHERE EXISTS (
        SELECT 1 FROM fin_late_doc_date_decision d
        WHERE d.org_id = NEW.org_id AND d.id = NEW.decision_id
          AND d.target_period <> NEW.target_period
    );
    SELECT RAISE(ABORT, 'ERR_LATE_AMOUNT_MISMATCH')
    WHERE EXISTS (
        SELECT 1 FROM fin_late_doc_date_decision d
        WHERE d.org_id = NEW.org_id AND d.id = NEW.decision_id
          AND (d.currency_code <> NEW.currency_code OR d.amount_minor <> NEW.net_amount_minor)
    );
    SELECT RAISE(ABORT, 'ERR_CLOSE_RUN_SCOPE_MISMATCH')
    WHERE NEW.close_run_id IS NOT NULL
      AND NOT EXISTS (
          SELECT 1 FROM fin_month_close_run r
          WHERE r.org_id = NEW.org_id
            AND r.id = NEW.close_run_id
            AND r.book_code = NEW.book_code
            AND r.posting_period = NEW.target_period
      );
END;

-- Safe read-only view for historical/old readers joining run lifecycle with nullable provenance.
CREATE VIEW IF NOT EXISTS fin_month_close_history_view AS
SELECT
    r.org_id,
    r.id AS close_run_id,
    r.book_code,
    r.posting_period,
    r.is_year_reformation,
    r.status,
    r.input_fingerprint AS financial_fingerprint,
    r.superseded_run_id,
    r.started_at,
    r.completed_at,
    a.id AS attempt_receipt_id,
    COALESCE(a.origin_status, 'LEGACY_V1_UNKNOWN') AS origin_status,
    COALESCE(a.schema_version, 1) AS schema_version,
    a.intent_key,
    a.composite_input_digest,
    a.actor_id,
    a.permission_epoch,
    a.policy_version,
    a.period_lock_epoch,
    a.budget_version,
    a.currency_code,
    a.budget_plan_minor,
    a.budget_actual_minor,
    a.budget_variance_minor,
    a.readiness_snapshot_digest,
    a.outcome_kind,
    a.recorded_at_ms
FROM fin_month_close_run r
LEFT JOIN fin_month_close_attempt_receipt a
    ON a.org_id = r.org_id AND a.close_run_id = r.id;
