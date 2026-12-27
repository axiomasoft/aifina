-- PostgreSQL 19 guards for append-only TKS receipt history and discrepancy records.

CREATE INDEX IF NOT EXISTS ru_tks_receipt_event_docflow_idx
    ON public.ru_tks_receipt_event (org_id, docflow_id, occurred_at_ms, recorded_at_ms);

CREATE INDEX IF NOT EXISTS ru_tks_receipt_event_submission_idx
    ON public.ru_tks_receipt_event (org_id, submission_id, evidence_status);

CREATE INDEX IF NOT EXISTS ru_tks_receipt_discrepancy_docflow_idx
    ON public.ru_tks_receipt_discrepancy (org_id, docflow_id, recorded_at_ms);

CREATE OR REPLACE FUNCTION axioma.fn_tks_receipt_event_guard()
RETURNS trigger LANGUAGE plpgsql AS $tkr_fn$
DECLARE
    v_flow record;
    v_sub record;
BEGIN
    SELECT operator_name, operator_docflow_id, submission_id
      INTO v_flow
      FROM public.ru_tks_docflow
     WHERE org_id = NEW.org_id AND id = NEW.docflow_id;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'ERR_TKS_DOCFLOW_NOT_FOUND' USING ERRCODE = '23503';
    END IF;
    IF v_flow.operator_name <> NEW.operator_name
       OR v_flow.operator_docflow_id <> NEW.operator_docflow_id THEN
        RAISE EXCEPTION 'ERR_TKS_DOCFLOW_SCOPE_MISMATCH' USING ERRCODE = '23514';
    END IF;
    IF v_flow.submission_id IS NOT NULL
       AND NEW.submission_id IS DISTINCT FROM v_flow.submission_id THEN
        RAISE EXCEPTION 'ERR_TKS_DOCFLOW_SUBMISSION_MISMATCH' USING ERRCODE = '23514';
    END IF;
    IF NEW.submission_id IS NOT NULL THEN
        SELECT snapshot_id, fns_authority_code
          INTO v_sub
          FROM public.ru_tax_submission_outbox
         WHERE org_id = NEW.org_id AND id = NEW.submission_id;
        IF NOT FOUND THEN
            RAISE EXCEPTION 'ERR_TKS_SUBMISSION_NOT_FOUND' USING ERRCODE = '23503';
        END IF;
        IF NEW.snapshot_id IS NOT NULL AND v_sub.snapshot_id <> NEW.snapshot_id THEN
            RAISE EXCEPTION 'ERR_TKS_SUBMISSION_SNAPSHOT_MISMATCH' USING ERRCODE = '23514';
        END IF;
        IF NEW.fns_authority_code IS NOT NULL AND v_sub.fns_authority_code <> NEW.fns_authority_code THEN
            RAISE EXCEPTION 'ERR_TKS_SUBMISSION_RECIPIENT_MISMATCH' USING ERRCODE = '23514';
        END IF;
    END IF;
    IF NEW.evidence_status = 'CONFIRMED_EVIDENCE'
       AND NEW.stage IN ('ACCEPTED', 'REJECTED')
       AND EXISTS (
           SELECT 1
             FROM public.ru_tks_receipt_event e
            WHERE e.org_id = NEW.org_id
              AND e.docflow_id = NEW.docflow_id
              AND e.evidence_status = 'CONFIRMED_EVIDENCE'
              AND e.stage IN ('ACCEPTED', 'REJECTED')
              AND e.stage <> NEW.stage
       ) THEN
        RAISE EXCEPTION 'ERR_TKS_TERMINAL_CONFLICT' USING ERRCODE = '23514';
    END IF;
    RETURN NEW;
END;
$tkr_fn$;
DROP TRIGGER IF EXISTS trg_pg_tks_receipt_event_guard ON public.ru_tks_receipt_event;
CREATE TRIGGER trg_pg_tks_receipt_event_guard
    BEFORE INSERT ON public.ru_tks_receipt_event
    FOR EACH ROW EXECUTE FUNCTION axioma.fn_tks_receipt_event_guard();

CREATE OR REPLACE FUNCTION axioma.fn_tks_receipt_discrepancy_guard()
RETURNS trigger LANGUAGE plpgsql AS $tkd_fn$
BEGIN
    IF NEW.docflow_id IS NOT NULL AND NOT EXISTS (
        SELECT 1 FROM public.ru_tks_docflow d
         WHERE d.org_id = NEW.org_id AND d.id = NEW.docflow_id
    ) THEN
        RAISE EXCEPTION 'ERR_TKS_DOCFLOW_NOT_FOUND' USING ERRCODE = '23503';
    END IF;
    IF NEW.submission_id IS NOT NULL AND NOT EXISTS (
        SELECT 1 FROM public.ru_tax_submission_outbox s
         WHERE s.org_id = NEW.org_id AND s.id = NEW.submission_id
    ) THEN
        RAISE EXCEPTION 'ERR_TKS_SUBMISSION_NOT_FOUND' USING ERRCODE = '23503';
    END IF;
    RETURN NEW;
END;
$tkd_fn$;
DROP TRIGGER IF EXISTS trg_pg_tks_receipt_discrepancy_guard ON public.ru_tks_receipt_discrepancy;
CREATE TRIGGER trg_pg_tks_receipt_discrepancy_guard
    BEFORE INSERT ON public.ru_tks_receipt_discrepancy
    FOR EACH ROW EXECUTE FUNCTION axioma.fn_tks_receipt_discrepancy_guard();

-- Safe read-only view: legacy raw_state never becomes confirmed_terminal_stage without evidence.
CREATE OR REPLACE VIEW public.ru_tks_docflow_effective_view
WITH (security_invoker = true) AS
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
          FROM public.ru_tks_receipt_event e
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
            SELECT 1 FROM public.ru_tks_receipt_event e
             WHERE e.org_id = d.org_id
               AND e.docflow_id = d.id
               AND e.evidence_status = 'CONFIRMED_EVIDENCE'
               AND e.stage IN ('ACCEPTED', 'REJECTED')
               AND e.evidence_sha256 IS NOT NULL
               AND e.evidence_ref IS NOT NULL
               AND (e.submission_id IS NULL OR (e.snapshot_id IS NOT NULL AND e.fns_authority_code IS NOT NULL))
        ) THEN 'CONFIRMED_EVIDENCE'
        WHEN EXISTS (
            SELECT 1 FROM public.ru_tks_receipt_discrepancy x
             WHERE x.org_id = d.org_id AND x.docflow_id = d.id
        ) THEN 'CONFLICT_HOLD'
        ELSE 'UNVERIFIED_LEGACY'
    END AS evidence_status,
    (
        SELECT COUNT(*) FROM public.ru_tks_receipt_event e
         WHERE e.org_id = d.org_id AND e.docflow_id = d.id
           AND e.evidence_status = 'CONFIRMED_EVIDENCE'
    ) AS confirmed_event_count,
    (
        SELECT COUNT(*) FROM public.ru_tks_receipt_event e
         WHERE e.org_id = d.org_id AND e.docflow_id = d.id
           AND e.evidence_status = 'UNVERIFIED_LEGACY'
    ) AS legacy_event_count,
    (
        SELECT COUNT(*) FROM public.ru_tks_receipt_discrepancy x
         WHERE x.org_id = d.org_id AND x.docflow_id = d.id
    ) AS discrepancy_count,
    d.updated_at_ms
FROM public.ru_tks_docflow d
LEFT JOIN public.ru_tax_submission_outbox s
    ON s.org_id = d.org_id AND s.id = d.submission_id;

ALTER VIEW public.ru_tks_docflow_effective_view OWNER TO aifina_owner;
REVOKE ALL ON public.ru_tks_docflow_effective_view FROM PUBLIC;
GRANT SELECT ON public.ru_tks_docflow_effective_view TO axioma_app, axioma_ledger_guard;
