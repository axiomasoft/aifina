-- PostgreSQL 19 guards for append-only month-close history, provenance, and late-document links.

CREATE UNIQUE INDEX IF NOT EXISTS fin_month_close_run_scope_id_uq
    ON public.fin_month_close_run (org_id, book_code, posting_period, id);

CREATE INDEX IF NOT EXISTS fin_month_close_attempt_run_period_idx
    ON public.fin_month_close_attempt_receipt (org_id, book_code, posting_period, recorded_at_ms);

CREATE INDEX IF NOT EXISTS fin_late_doc_decision_doc_part_idx
    ON public.fin_late_doc_date_decision (org_id, book_code, document_id, external_part_key);

CREATE OR REPLACE FUNCTION axioma.fn_month_close_attempt_receipt_guard()
RETURNS trigger LANGUAGE plpgsql AS $mch_fn$
DECLARE
    v_run record;
    v_pred record;
BEGIN
    IF NEW.superseded_run_id IS NOT NULL AND NEW.superseded_run_id = NEW.close_run_id THEN
        RAISE EXCEPTION 'ERR_CLOSE_PREDECESSOR_SELF' USING ERRCODE = '23514';
    END IF;
    SELECT book_code, posting_period, is_year_reformation, input_fingerprint, superseded_run_id
      INTO v_run
      FROM public.fin_month_close_run
     WHERE org_id = NEW.org_id AND id = NEW.close_run_id;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'ERR_CLOSE_RUN_NOT_FOUND' USING ERRCODE = '23503';
    END IF;
    IF v_run.book_code <> NEW.book_code
       OR v_run.posting_period <> NEW.posting_period
       OR v_run.is_year_reformation <> NEW.is_year_reformation
       OR v_run.input_fingerprint <> NEW.financial_fingerprint
       OR v_run.superseded_run_id IS DISTINCT FROM NEW.superseded_run_id THEN
        RAISE EXCEPTION 'ERR_CLOSE_RECEIPT_RUN_MISMATCH' USING ERRCODE = '23514';
    END IF;
    IF NEW.superseded_run_id IS NOT NULL THEN
        SELECT book_code, posting_period, status
          INTO v_pred
          FROM public.fin_month_close_run
         WHERE org_id = NEW.org_id AND id = NEW.superseded_run_id;
        IF NOT FOUND
           OR v_pred.book_code <> NEW.book_code
           OR v_pred.posting_period <> NEW.posting_period THEN
            RAISE EXCEPTION 'ERR_CLOSE_PREDECESSOR_MISMATCH' USING ERRCODE = '23514';
        END IF;
        IF NEW.origin_status = 'CONFIRMED_V2'
           AND v_pred.status NOT IN ('SUCCEEDED', 'SUPERSEDED') THEN
            RAISE EXCEPTION 'ERR_CLOSE_PREDECESSOR_INVALID_STATUS' USING ERRCODE = '23514';
        END IF;
    END IF;
    RETURN NEW;
END;
$mch_fn$;
DROP TRIGGER IF EXISTS trg_pg_month_close_attempt_guard ON public.fin_month_close_attempt_receipt;
CREATE TRIGGER trg_pg_month_close_attempt_guard
    BEFORE INSERT ON public.fin_month_close_attempt_receipt
    FOR EACH ROW EXECUTE FUNCTION axioma.fn_month_close_attempt_receipt_guard();

CREATE OR REPLACE FUNCTION axioma.fn_late_doc_posting_link_guard()
RETURNS trigger LANGUAGE plpgsql AS $mcl_fn$
DECLARE
    v_dec record;
    v_run record;
BEGIN
    SELECT intent_key, decision_digest, resolution, target_period, currency_code, amount_minor
      INTO v_dec
      FROM public.fin_late_doc_date_decision
     WHERE org_id = NEW.org_id
       AND book_code = NEW.book_code
       AND document_id = NEW.document_id
       AND external_part_key = NEW.external_part_key
       AND id = NEW.decision_id;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'ERR_LATE_DECISION_SCOPE_MISMATCH' USING ERRCODE = '23503';
    END IF;
    IF NEW.posting_intent_key = v_dec.intent_key THEN
        RAISE EXCEPTION 'ERR_LATE_POSTING_REUSES_D1_KEY' USING ERRCODE = '23514';
    END IF;
    IF NEW.decision_digest <> v_dec.decision_digest THEN
        RAISE EXCEPTION 'ERR_LATE_DECISION_DIGEST_MISMATCH' USING ERRCODE = '23514';
    END IF;
    IF v_dec.resolution NOT IN ('admit_original_period', 'redirect_open_period') THEN
        RAISE EXCEPTION 'ERR_LATE_DECISION_NOT_POSTABLE' USING ERRCODE = '23514';
    END IF;
    IF NEW.target_period <> v_dec.target_period THEN
        RAISE EXCEPTION 'ERR_LATE_PERIOD_MISMATCH' USING ERRCODE = '23514';
    END IF;
    IF NEW.currency_code <> v_dec.currency_code OR NEW.net_amount_minor <> v_dec.amount_minor THEN
        RAISE EXCEPTION 'ERR_LATE_AMOUNT_MISMATCH' USING ERRCODE = '23514';
    END IF;
    IF NEW.close_run_id IS NOT NULL THEN
        SELECT book_code, posting_period
          INTO v_run
          FROM public.fin_month_close_run
         WHERE org_id = NEW.org_id AND id = NEW.close_run_id;
        IF NOT FOUND
           OR v_run.book_code <> NEW.book_code
           OR v_run.posting_period <> NEW.target_period THEN
            RAISE EXCEPTION 'ERR_CLOSE_RUN_SCOPE_MISMATCH' USING ERRCODE = '23514';
        END IF;
    END IF;
    RETURN NEW;
END;
$mcl_fn$;
DROP TRIGGER IF EXISTS trg_pg_late_doc_posting_link_guard ON public.fin_late_doc_posting_link;
CREATE TRIGGER trg_pg_late_doc_posting_link_guard
    BEFORE INSERT ON public.fin_late_doc_posting_link
    FOR EACH ROW EXECUTE FUNCTION axioma.fn_late_doc_posting_link_guard();

-- Safe read-only view for historical/old readers joining run lifecycle with nullable provenance.
CREATE OR REPLACE VIEW public.fin_month_close_history_view
WITH (security_invoker = true) AS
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
FROM public.fin_month_close_run r
LEFT JOIN public.fin_month_close_attempt_receipt a
    ON a.org_id = r.org_id AND a.close_run_id = r.id;

ALTER VIEW public.fin_month_close_history_view OWNER TO aifina_owner;
GRANT SELECT ON public.fin_month_close_history_view TO axioma_app, axioma_ledger_guard;
