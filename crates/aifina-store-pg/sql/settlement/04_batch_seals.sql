-- Deferred batch conservation guard, storno unallocation guard (`ERR_STORNO_REQUIRES_UNALLOCATION`),
-- and mixed-line `settlement_reclass` support in journal line & ceiling triggers.

CREATE OR REPLACE FUNCTION axioma.fn_verify_settlement_batch_conservation()
RETURNS TRIGGER
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    v_leg_count       BIGINT;
    v_ccy_count       BIGINT;
    v_agency_mismatch BIGINT;
    v_dr_cnt          BIGINT;
    v_cr_cnt          BIGINT;
    v_dr_amt          NUMERIC;
    v_cr_amt          NUMERIC;
    v_dr_bu           NUMERIC;
    v_cr_bu           NUMERIC;
    v_orig_kind       TEXT;
    v_single_leg_ok   BOOLEAN;
BEGIN
    SELECT
        COUNT(*),
        COUNT(DISTINCT oi.currency),
        COUNT(DISTINCT COALESCE(oi.agency_principal_party_id, '__OWN__')),
        COUNT(*) FILTER (WHERE l.leg_role = 'DEBIT_OBLIGATION'),
        COUNT(*) FILTER (WHERE l.leg_role = 'CREDIT_SETTLEMENT'),
        COALESCE(SUM(ABS(l.delta_amount_minor)) FILTER (WHERE l.leg_role = 'DEBIT_OBLIGATION'), 0),
        COALESCE(SUM(ABS(l.delta_amount_minor)) FILTER (WHERE l.leg_role = 'CREDIT_SETTLEMENT'), 0),
        COALESCE(SUM(ABS(l.delta_bu_base_minor)) FILTER (WHERE l.leg_role = 'DEBIT_OBLIGATION'), 0),
        COALESCE(SUM(ABS(l.delta_bu_base_minor)) FILTER (WHERE l.leg_role = 'CREDIT_SETTLEMENT'), 0)
    INTO v_leg_count, v_ccy_count, v_agency_mismatch, v_dr_cnt, v_cr_cnt, v_dr_amt, v_cr_amt, v_dr_bu, v_cr_bu
    FROM public.fin_settlement_leg l
    JOIN public.fin_open_item oi
      ON oi.org_id = l.org_id AND oi.id = l.open_item_id
    WHERE l.org_id = NEW.org_id AND l.batch_id = NEW.id;

    IF NEW.batch_kind = 'UNALLOCATION' THEN
        SELECT orig.batch_kind INTO v_orig_kind
        FROM public.fin_settlement_batch orig
        WHERE orig.org_id = NEW.org_id AND orig.id = NEW.reversal_of_batch_id;
    END IF;

    v_single_leg_ok := NEW.batch_kind = 'WRITE_OFF'
        OR (NEW.batch_kind = 'UNALLOCATION' AND v_orig_kind = 'WRITE_OFF');

    IF v_leg_count <> NEW.expected_legs
       OR (v_single_leg_ok AND v_leg_count < 1)
       OR (NOT v_single_leg_ok AND v_leg_count < 2) THEN
        RAISE EXCEPTION 'ERR_SETTLEMENT_MIN_LEGS: batch % (%) has %/% legs', NEW.id, NEW.batch_kind, v_leg_count, NEW.expected_legs
            USING ERRCODE = '23514';
    END IF;

    IF v_agency_mismatch > 1 THEN
        RAISE EXCEPTION 'ERR_AGENCY_OWN_NETTING_FORBIDDEN: batch % mixes agent principal and own open items', NEW.id
            USING ERRCODE = '23514';
    END IF;

    IF v_ccy_count > 1 AND NEW.fx_realized_entry_id IS NULL THEN
        RAISE EXCEPTION 'ERR_SETTLEMENT_FX_BASIS_REQUIRED: batch % crosses currencies without fx_realized_entry_id', NEW.id
            USING ERRCODE = '23514';
    END IF;

    IF NOT v_single_leg_ok THEN
        IF v_dr_cnt = 0 OR v_cr_cnt = 0 THEN
            RAISE EXCEPTION 'ERR_SETTLEMENT_IMBALANCE: batch % requires both DEBIT_OBLIGATION and CREDIT_SETTLEMENT legs', NEW.id
                USING ERRCODE = '23514';
        END IF;
        IF v_ccy_count = 1 AND v_dr_amt <> v_cr_amt THEN
            RAISE EXCEPTION 'ERR_SETTLEMENT_IMBALANCE: batch % debit legs % <> credit legs %', NEW.id, v_dr_amt, v_cr_amt
                USING ERRCODE = '23514';
        END IF;
        IF v_ccy_count > 1 AND v_dr_bu <> v_cr_bu THEN
            RAISE EXCEPTION 'ERR_SETTLEMENT_IMBALANCE: batch % base debit % <> base credit %', NEW.id, v_dr_bu, v_cr_bu
                USING ERRCODE = '23514';
        END IF;
    END IF;

    RETURN NULL;
END;
$$;
ALTER FUNCTION axioma.fn_verify_settlement_batch_conservation() OWNER TO axioma_ledger_guard;
REVOKE ALL ON FUNCTION axioma.fn_verify_settlement_batch_conservation() FROM PUBLIC;

DROP TRIGGER IF EXISTS trg_fin_settlement_batch_conservation ON public.fin_settlement_batch;
CREATE CONSTRAINT TRIGGER trg_fin_settlement_batch_conservation
    AFTER INSERT ON public.fin_settlement_batch
    DEFERRABLE INITIALLY DEFERRED
    FOR EACH ROW EXECUTE FUNCTION axioma.fn_verify_settlement_batch_conservation();

CREATE OR REPLACE FUNCTION axioma.fn_guard_storno_allocated_open_item()
RETURNS TRIGGER
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    v_orig_entry_id TEXT;
    v_entry_kind    TEXT;
BEGIN
    IF NEW.storno_of_line_id IS NULL THEN
        RETURN NEW;
    END IF;

    SELECT entry_id INTO v_orig_entry_id
    FROM public.fin_journal_line
    WHERE org_id = NEW.org_id AND id = NEW.storno_of_line_id;

    SELECT entry_kind INTO v_entry_kind
    FROM public.fin_journal_entry
    WHERE org_id = NEW.org_id AND id = NEW.entry_id;

    IF v_entry_kind = 'settlement_reclass' THEN
        IF EXISTS (
            SELECT 1 FROM public.fin_open_item oi
            WHERE oi.org_id = NEW.org_id
              AND oi.source_entry_id = v_orig_entry_id
              AND oi.item_kind IN ('AR_ADVANCE', 'AP_ADVANCE')
              AND oi.open_amount_minor < ABS(NEW.amount_minor)
        ) THEN
            RAISE EXCEPTION 'ERR_STORNO_REQUIRES_UNALLOCATION: advance open balance insufficient for reclass'
                USING ERRCODE = '23514';
        END IF;
    ELSE
        IF EXISTS (
            SELECT 1 FROM public.fin_open_item oi
            WHERE oi.org_id = NEW.org_id
              AND oi.source_entry_id = v_orig_entry_id
              AND oi.open_amount_minor < oi.orig_amount_minor
        ) THEN
            RAISE EXCEPTION 'ERR_STORNO_REQUIRES_UNALLOCATION: allocated open items must be unallocated before storno'
                USING ERRCODE = '23514';
        END IF;
    END IF;

    RETURN NEW;
END;
$$;
ALTER FUNCTION axioma.fn_guard_storno_allocated_open_item() OWNER TO axioma_ledger_guard;
REVOKE ALL ON FUNCTION axioma.fn_guard_storno_allocated_open_item() FROM PUBLIC;

DROP TRIGGER IF EXISTS trg_fin_line_02_storno_unalloc_guard ON public.fin_journal_line;
CREATE TRIGGER trg_fin_line_02_storno_unalloc_guard
    BEFORE INSERT ON public.fin_journal_line
    FOR EACH ROW EXECUTE FUNCTION axioma.fn_guard_storno_allocated_open_item();

CREATE OR REPLACE FUNCTION axioma.journal_line_guard() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,public,pg_temp AS $$
BEGIN
IF NOT EXISTS(
    SELECT 1 FROM fin_journal_entry e
    WHERE e.org_id=NEW.org_id AND e.id=NEW.entry_id AND e.book_code=NEW.book_code
      AND e.is_sensitive_entry=NEW.is_sensitive_entry AND e.recon_bridge_code=NEW.recon_bridge_code
      AND (
        (e.entry_kind='settlement_reclass' AND NOT e.is_red_storno AND e.reversal_of_id IS NULL AND NEW.is_red_storno=(NEW.storno_of_line_id IS NOT NULL))
        OR (e.entry_kind<>'settlement_reclass' AND e.is_red_storno=NEW.is_red_storno AND (e.reversal_of_id IS NULL)=(NEW.storno_of_line_id IS NULL))
      )
) THEN RAISE EXCEPTION 'ERR_JOURNAL_LINE_HEADER' USING ERRCODE='23514'; END IF;
IF EXISTS(SELECT 1 FROM fin_entry_seal WHERE org_id=NEW.org_id AND entry_id=NEW.entry_id) THEN RAISE EXCEPTION 'ERR_ENTRY_ALREADY_SEALED' USING ERRCODE='55000'; END IF;
IF (NEW.amount_minor=0 AND NEW.base_amount_minor=0 AND NEW.nu_amount_minor=0 AND NEW.qty_micro=0) OR ((NEW.is_red_storno AND NEW.amount_minor>0) OR (NOT NEW.is_red_storno AND NEW.amount_minor<0) OR (NEW.is_red_storno AND NEW.base_amount_minor>0) OR (NOT NEW.is_red_storno AND NEW.base_amount_minor<0) OR (NEW.is_red_storno AND NEW.nu_amount_minor>0) OR (NOT NEW.is_red_storno AND NEW.nu_amount_minor<0) OR (NEW.is_red_storno AND NEW.qty_micro>0) OR (NOT NEW.is_red_storno AND NEW.qty_micro<0)) THEN RAISE EXCEPTION 'ERR_JOURNAL_SIGN' USING ERRCODE='23514'; END IF;
IF NOT EXISTS(SELECT 1 FROM fin_account_version v JOIN fin_account a ON a.org_id=v.org_id AND a.id=v.account_id JOIN fin_journal_entry e ON e.org_id=NEW.org_id AND e.id=NEW.entry_id AND e.book_code=NEW.book_code
 WHERE v.org_id=NEW.org_id AND v.id=NEW.account_version_id AND v.is_postable AND a.book_scope IN ('SHARED',NEW.book_code)
 AND (NEW.storno_of_line_id IS NOT NULL OR (v.valid_from<=e.occurred_on AND (v.valid_to IS NULL OR v.valid_to>e.occurred_on) AND v.recorded_at<=e.posted_at AND (v.superseded_at IS NULL OR v.superseded_at>e.posted_at)))) THEN RAISE EXCEPTION 'ERR_ACCOUNT_VERSION_MISSING' USING ERRCODE='23514'; END IF;
IF NEW.nu_amount_minor<>0 AND (NEW.book_code<>'RSBU' OR NOT EXISTS(SELECT 1 FROM fin_journal_entry h WHERE h.org_id=NEW.org_id AND h.id=NEW.entry_id AND h.tax_period_nu IS NOT NULL) OR NOT EXISTS(SELECT 1 FROM fin_account_version WHERE org_id=NEW.org_id AND id=NEW.account_version_id AND is_tax_tracked_nu)) THEN RAISE EXCEPTION 'ERR_NU_NOT_TRACKED_ON_ACCOUNT' USING ERRCODE='23514'; END IF;
IF NOT NEW.is_sensitive_entry AND EXISTS(SELECT 1 FROM ref_article WHERE org_id=NEW.org_id AND id=NEW.article_id AND is_sensitive) THEN RAISE EXCEPTION 'ERR_SENSITIVE_ASYMMETRY' USING ERRCODE='23514'; END IF;
RETURN NEW;
END $$;
ALTER FUNCTION axioma.journal_line_guard() OWNER TO axioma_ledger_guard;
REVOKE ALL ON FUNCTION axioma.journal_line_guard() FROM PUBLIC;

CREATE OR REPLACE FUNCTION axioma.journal_consume_ceiling() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,public,pg_temp AS $$
BEGIN
IF NEW.storno_of_line_id IS NOT NULL AND NOT EXISTS(
 SELECT 1 FROM fin_journal_line o
 JOIN fin_entry_seal s ON s.org_id=o.org_id AND s.entry_id=o.entry_id
 JOIN fin_journal_entry e ON e.org_id=o.org_id AND e.id=NEW.entry_id AND (e.reversal_of_id=o.entry_id OR (e.entry_kind='settlement_reclass' AND NEW.is_red_storno))
 WHERE o.org_id=NEW.org_id AND o.id=NEW.storno_of_line_id AND o.storno_of_line_id IS NULL AND (o.side=NEW.side)=NEW.is_red_storno
 AND o.account_version_id IS NOT DISTINCT FROM NEW.account_version_id
 AND o.currency IS NOT DISTINCT FROM NEW.currency
 AND o.book_code IS NOT DISTINCT FROM NEW.book_code
 AND o.party_id IS NOT DISTINCT FROM NEW.party_id
 AND o.contract_id IS NOT DISTINCT FROM NEW.contract_id
 AND o.article_id IS NOT DISTINCT FROM NEW.article_id
 AND o.direction_id IS NOT DISTINCT FROM NEW.direction_id
 AND o.dimension_set_id IS NOT DISTINCT FROM NEW.dimension_set_id
 AND o.open_item_id IS NOT DISTINCT FROM NEW.open_item_id
 AND o.pbu18_origin IS NOT DISTINCT FROM NEW.pbu18_origin
 AND o.tax_diff_code IS NOT DISTINCT FROM NEW.tax_diff_code
 AND o.tax_calculation_id IS NOT DISTINCT FROM NEW.tax_calculation_id
 AND o.is_sensitive_entry IS NOT DISTINCT FROM NEW.is_sensitive_entry) THEN RAISE EXCEPTION 'ERR_STORNO_ANALYTIC_MISMATCH' USING ERRCODE='23514'; END IF;
INSERT INTO fin_storno_ceiling(org_id,orig_line_id,book_code,cum_amount_minor,cum_base_minor,cum_nu_minor,cum_qty_micro,updated_at)
 SELECT NEW.org_id,NEW.storno_of_line_id,NEW.book_code,abs(NEW.amount_minor),abs(NEW.base_amount_minor),abs(NEW.nu_amount_minor),abs(NEW.qty_micro),NEW.created_at WHERE NEW.storno_of_line_id IS NOT NULL
 ON CONFLICT(org_id,orig_line_id) DO UPDATE SET cum_amount_minor=fin_storno_ceiling.cum_amount_minor+excluded.cum_amount_minor,
 cum_base_minor=fin_storno_ceiling.cum_base_minor+excluded.cum_base_minor,
 cum_nu_minor=fin_storno_ceiling.cum_nu_minor+excluded.cum_nu_minor,
 cum_qty_micro=fin_storno_ceiling.cum_qty_micro+excluded.cum_qty_micro,updated_at=excluded.updated_at;
IF EXISTS(SELECT 1 FROM fin_storno_ceiling c JOIN fin_journal_line o ON o.org_id=c.org_id AND o.id=c.orig_line_id WHERE c.org_id=NEW.org_id AND c.orig_line_id=NEW.storno_of_line_id AND (c.cum_amount_minor>o.amount_minor OR c.cum_base_minor>o.base_amount_minor OR c.cum_nu_minor>o.nu_amount_minor OR c.cum_qty_micro>o.qty_micro)) THEN RAISE EXCEPTION 'I3_STORNO_OVERFLOW' USING ERRCODE='23514'; END IF;
RETURN NEW;
END $$;
ALTER FUNCTION axioma.journal_consume_ceiling() OWNER TO axioma_ledger_guard;
REVOKE ALL ON FUNCTION axioma.journal_consume_ceiling() FROM PUBLIC;

CREATE OR REPLACE VIEW public.settlement_schema_version AS SELECT 1 AS version;
GRANT SELECT ON public.settlement_schema_version TO axioma_app, axioma_ledger_guard;
