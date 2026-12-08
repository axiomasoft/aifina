-- PostgreSQL 19 FX revaluation WORM immutability (`ERR_LEDGER_IMMUTABLE`), trigger-only `fin_open_item`
-- base delta application, KUDIR spread uniqueness, and `fx_revaluation` journal guard extensions.

CREATE OR REPLACE FUNCTION axioma.fn_guard_fx_revaluation_immutable()
RETURNS TRIGGER
LANGUAGE plpgsql
AS $$
BEGIN
    RAISE EXCEPTION 'ERR_LEDGER_IMMUTABLE: % on fin_fx_revaluation is forbidden', TG_OP
        USING ERRCODE = '55000';
END;
$$;
ALTER FUNCTION axioma.fn_guard_fx_revaluation_immutable() OWNER TO aifina_owner;
GRANT EXECUTE ON FUNCTION axioma.fn_guard_fx_revaluation_immutable() TO axioma_app, axioma_ledger_guard, aifina_runtime, aifina_worker;

DROP TRIGGER IF EXISTS trg_00_fin_fx_revaluation_ledger_immutable ON public.fin_fx_revaluation;
CREATE TRIGGER trg_00_fin_fx_revaluation_ledger_immutable
    BEFORE UPDATE OR DELETE ON public.fin_fx_revaluation
    FOR EACH ROW EXECUTE FUNCTION axioma.fn_guard_fx_revaluation_immutable();

CREATE OR REPLACE FUNCTION axioma.fn_guard_fx_revaluation_before()
RETURNS TRIGGER
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
BEGIN
    IF NEW.bu_entry_id IS NOT NULL AND NOT EXISTS (
        SELECT 1 FROM public.fin_journal_entry e
        WHERE e.org_id = NEW.org_id AND e.id = NEW.bu_entry_id AND e.book_code = NEW.book_code
    ) THEN
        RAISE EXCEPTION 'ERR_FX_ENTRY_BOOK_MISMATCH: bu_entry_id % not in book %', NEW.bu_entry_id, NEW.book_code
            USING ERRCODE = '23514';
    END IF;
    IF NEW.nu_entry_id IS NOT NULL AND NOT EXISTS (
        SELECT 1 FROM public.fin_journal_entry e
        WHERE e.org_id = NEW.org_id AND e.id = NEW.nu_entry_id AND e.book_code = NEW.book_code
    ) THEN
        RAISE EXCEPTION 'ERR_FX_ENTRY_BOOK_MISMATCH: nu_entry_id % not in book %', NEW.nu_entry_id, NEW.book_code
            USING ERRCODE = '23514';
    END IF;
    IF NEW.reversal_of_id IS NOT NULL AND NOT EXISTS (
        SELECT 1 FROM public.fin_fx_revaluation r
        WHERE r.org_id = NEW.org_id AND r.id = NEW.reversal_of_id AND r.book_code = NEW.book_code
    ) THEN
        RAISE EXCEPTION 'ERR_FX_REVERSAL_MISMATCH: reversal_of_id % invalid', NEW.reversal_of_id
            USING ERRCODE = '23514';
    END IF;
    RETURN NEW;
END;
$$;
ALTER FUNCTION axioma.fn_guard_fx_revaluation_before() OWNER TO axioma_ledger_guard;
REVOKE ALL ON FUNCTION axioma.fn_guard_fx_revaluation_before() FROM PUBLIC;

DROP TRIGGER IF EXISTS trg_fin_fx_revaluation_before ON public.fin_fx_revaluation;
CREATE TRIGGER trg_fin_fx_revaluation_before
    BEFORE INSERT ON public.fin_fx_revaluation
    FOR EACH ROW EXECUTE FUNCTION axioma.fn_guard_fx_revaluation_before();

CREATE OR REPLACE FUNCTION axioma.fn_apply_fx_revaluation_delta()
RETURNS TRIGGER
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
BEGIN
    IF NEW.open_item_id IS NOT NULL AND (NEW.delta_bu_minor <> 0 OR NEW.delta_nu_base_minor <> 0) THEN
        UPDATE public.fin_open_item
        SET
            open_bu_base_minor = open_bu_base_minor + NEW.delta_bu_minor,
            open_nu_base_minor = open_nu_base_minor + NEW.delta_nu_base_minor,
            updated_at = NEW.created_at_ms
        WHERE org_id = NEW.org_id
          AND id = NEW.open_item_id
          AND book_code = NEW.book_code
          AND open_bu_base_minor = NEW.prev_bu_base_minor
          AND open_nu_base_minor = NEW.prev_nu_base_minor;
        IF NOT FOUND THEN
            RAISE EXCEPTION 'ERR_FX_STALE_OPEN_ITEM_BASE: open_item % base mismatch during FX apply', NEW.open_item_id
                USING ERRCODE = '23514';
        END IF;
    END IF;
    RETURN NEW;
END;
$$;
ALTER FUNCTION axioma.fn_apply_fx_revaluation_delta() OWNER TO axioma_ledger_guard;
REVOKE ALL ON FUNCTION axioma.fn_apply_fx_revaluation_delta() FROM PUBLIC;

DROP TRIGGER IF EXISTS trg_fin_fx_revaluation_apply_delta ON public.fin_fx_revaluation;
CREATE TRIGGER trg_fin_fx_revaluation_apply_delta
    AFTER INSERT ON public.fin_fx_revaluation
    FOR EACH ROW EXECUTE FUNCTION axioma.fn_apply_fx_revaluation_delta();

CREATE UNIQUE INDEX IF NOT EXISTS sync_outbox_kudir_source_uq
    ON public.sync_outbox (org_id, item_type, aggregate_id)
    WHERE item_type = 'tax.kudir.fx_spread';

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
IF EXISTS(SELECT 1 FROM fin_entry_seal WHERE org_id=NEW.org_id AND entry_id=NEW.entry_id) THEN RAISE EXCEPTION 'ERR_ENTRY_ALREADY_SEALED' USING ERRCODE='23514'; END IF;
IF (NEW.amount_minor=0 AND NEW.base_amount_minor=0 AND NEW.nu_amount_minor=0 AND NEW.qty_micro=0) OR ((NEW.is_red_storno AND NEW.amount_minor>0) OR (NOT NEW.is_red_storno AND NEW.amount_minor<0) OR (NEW.is_red_storno AND NEW.base_amount_minor>0) OR (NOT NEW.is_red_storno AND NEW.base_amount_minor<0) OR (NEW.is_red_storno AND NEW.nu_amount_minor>0) OR (NOT NEW.is_red_storno AND NEW.nu_amount_minor<0) OR (NEW.is_red_storno AND NEW.qty_micro>0) OR (NOT NEW.is_red_storno AND NEW.qty_micro<0)) THEN RAISE EXCEPTION 'ERR_JOURNAL_SIGN' USING ERRCODE='23514'; END IF;
IF NOT EXISTS(SELECT 1 FROM fin_account_version v JOIN fin_account a ON a.org_id=v.org_id AND a.id=v.account_id JOIN fin_journal_entry e ON e.org_id=NEW.org_id AND e.id=NEW.entry_id AND e.book_code=NEW.book_code
 WHERE v.org_id=NEW.org_id AND v.id=NEW.account_version_id AND v.is_postable AND a.book_scope IN ('SHARED',NEW.book_code)
 AND (NEW.storno_of_line_id IS NOT NULL OR (v.valid_from<=e.occurred_on AND (v.valid_to IS NULL OR v.valid_to>e.occurred_on) AND v.recorded_at<=e.posted_at AND (v.superseded_at IS NULL OR v.superseded_at>e.posted_at)))) THEN RAISE EXCEPTION 'ERR_ACCOUNT_VERSION_MISSING' USING ERRCODE='23514'; END IF;
IF NEW.nu_amount_minor<>0 AND (NEW.book_code<>'RSBU' OR NOT EXISTS(SELECT 1 FROM fin_journal_entry h WHERE h.org_id=NEW.org_id AND h.id=NEW.entry_id AND h.tax_period_nu IS NOT NULL) OR (NOT EXISTS(SELECT 1 FROM fin_account_version WHERE org_id=NEW.org_id AND id=NEW.account_version_id AND is_tax_tracked_nu) AND NOT EXISTS(SELECT 1 FROM fin_journal_entry h WHERE h.org_id=NEW.org_id AND h.id=NEW.entry_id AND (h.entry_kind='fx_revaluation' OR (h.reversal_of_id IS NOT NULL AND EXISTS(SELECT 1 FROM fin_journal_entry o WHERE o.org_id=h.org_id AND o.id=h.reversal_of_id AND o.entry_kind='fx_revaluation')))))) THEN RAISE EXCEPTION 'ERR_NU_NOT_TRACKED_ON_ACCOUNT' USING ERRCODE='23514'; END IF;
IF NOT NEW.is_sensitive_entry AND EXISTS(SELECT 1 FROM ref_article WHERE org_id=NEW.org_id AND id=NEW.article_id AND is_sensitive) THEN RAISE EXCEPTION 'ERR_SENSITIVE_ASYMMETRY' USING ERRCODE='23514'; END IF;
RETURN NEW;
END $$;
ALTER FUNCTION axioma.journal_line_guard() OWNER TO axioma_ledger_guard;
REVOKE ALL ON FUNCTION axioma.journal_line_guard() FROM PUBLIC;

CREATE OR REPLACE FUNCTION axioma.journal_seal_group() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,public,pg_temp AS $$
DECLARE original_entry TEXT;
BEGIN
SELECT h.reversal_of_id INTO original_entry FROM fin_journal_entry h
 WHERE h.org_id=NEW.org_id AND h.id=NEW.entry_id AND h.storno_scope='full';
IF original_entry IS NOT NULL AND to_regclass('public.fin_open_item') IS NOT NULL THEN
 IF EXISTS(SELECT 1 FROM public.fin_open_item oi WHERE oi.org_id=NEW.org_id AND oi.source_entry_id=original_entry
  AND oi.open_amount_minor < oi.orig_amount_minor) THEN
  RAISE EXCEPTION 'ERR_STORNO_REQUIRES_UNALLOCATION' USING ERRCODE='23514';
 END IF;
END IF;
IF EXISTS(SELECT 1 FROM fin_journal_line l WHERE l.org_id=NEW.org_id AND l.entry_id=NEW.entry_id AND l.base_amount_minor<>coalesce((SELECT sum(p.base_amount_minor) FROM fin_journal_corr_pair p WHERE p.org_id=l.org_id AND p.entry_id=l.entry_id AND ((l.side='debit' AND p.debit_line_no=l.line_no) OR (l.side='credit' AND p.credit_line_no=l.line_no))),0)) THEN RAISE EXCEPTION 'ERR_CORR_PAIR_SUM_MISMATCH' USING ERRCODE='23514'; END IF;
IF EXISTS(SELECT 1 FROM fin_journal_entry h JOIN fin_journal_line o ON o.org_id=h.org_id AND o.entry_id=h.reversal_of_id WHERE h.org_id=NEW.org_id AND h.id=NEW.entry_id AND h.storno_scope='full' AND NOT EXISTS(SELECT 1 FROM fin_journal_line l WHERE l.org_id=h.org_id AND l.entry_id=h.id AND l.storno_of_line_id=o.id AND abs(l.amount_minor)=o.amount_minor AND abs(l.base_amount_minor)=o.base_amount_minor AND abs(l.nu_amount_minor)=o.nu_amount_minor AND abs(l.qty_micro)=o.qty_micro)) THEN RAISE EXCEPTION 'ERR_FULL_STORNO_INCOMPLETE' USING ERRCODE='23514'; END IF;
IF EXISTS(SELECT 1 FROM fin_journal_entry h WHERE h.org_id=NEW.org_id AND h.id=NEW.entry_id AND (
 NOT (
  (h.exact_emissions='["RSBU"]' AND h.group_count=1 AND h.recon_bridge_code IN ('CURRENT_PROFIT_TAX','TAX_TEMPORARY_DIFF','VALUATION_POLICY_DIFF')
   AND (h.entry_kind IN ('fx_revaluation','month_close','year_reformation') OR (h.entry_kind='regular' AND h.is_sensitive_entry) OR (h.reversal_of_id IS NOT NULL AND EXISTS(SELECT 1 FROM fin_journal_entry o WHERE o.org_id=h.org_id AND o.id=h.reversal_of_id AND (o.entry_kind IN ('fx_revaluation','month_close','year_reformation') OR o.is_sensitive_entry)))))
  OR (
   h.exact_emissions=CASE h.recon_bridge_code WHEN 'SCOPE_MGMT_ONLY' THEN '["MGMT"]' WHEN 'INTERCOMPANY_ELIMINATION' THEN '["MGMT_ELIM"]' ELSE '["RSBU","MGMT"]' END
   AND h.group_count=CASE WHEN h.recon_bridge_code IN ('SCOPE_MGMT_ONLY','INTERCOMPANY_ELIMINATION') THEN 1 ELSE 2 END
  )
 )
 OR h.group_count<>(SELECT count(*) FROM fin_journal_entry e WHERE e.org_id=h.org_id AND e.posting_group_id=h.posting_group_id)
 OR EXISTS(SELECT 1 FROM fin_journal_entry e WHERE e.org_id=h.org_id AND e.posting_group_id=h.posting_group_id AND (e.functional_currency<>h.functional_currency OR
 CASE h.recon_bridge_code WHEN 'SCOPE_MGMT_ONLY' THEN e.book_code<>'MGMT' WHEN 'INTERCOMPANY_ELIMINATION' THEN e.book_code<>'MGMT_ELIM' ELSE e.book_code NOT IN ('RSBU','MGMT') END))
 OR (h.recon_bridge_code IN ('IDENTICAL','VAT_EXTRACTION_BRIDGE','TAX_NON_DEDUCTIBLE_PERM') AND 0<>coalesce((SELECT sum(l.base_amount_minor * CASE WHEN l.side='credit' THEN 1 ELSE -1 END * CASE WHEN e.book_code='MGMT' THEN 1 ELSE -1 END)
 FROM fin_journal_entry e JOIN fin_journal_line l ON l.org_id=e.org_id AND l.entry_id=e.id JOIN fin_account_version v ON v.org_id=l.org_id AND v.id=l.account_version_id
 WHERE e.org_id=h.org_id AND e.posting_group_id=h.posting_group_id AND v.is_pre_tax_profit),0)))) THEN RAISE EXCEPTION 'ERR_RECON_BRIDGE_VIOLATION' USING ERRCODE='23514'; END IF;
IF EXISTS(SELECT 1 FROM fin_journal_entry h WHERE h.org_id=NEW.org_id AND h.id=NEW.entry_id AND NOT EXISTS(
 SELECT 1 FROM fin_posting_group g CROSS JOIN jsonb_array_elements(g.payload::jsonb -> 'posting' -> 'entries') WITH ORDINALITY AS e(value,ord)
 WHERE g.org_id=h.org_id AND g.id=h.posting_group_id AND g.payload::jsonb ->> 'id'=g.id AND g.id LIKE 'jrn\_%' ESCAPE '\'
 AND g.payload::jsonb -> 'identities' -> 0 ->> 'id'=g.entry_id AND (g.payload::jsonb -> 'identities' -> CAST(e.ord-1 AS integer)) ->> 'id'=h.id
 AND g.payload::jsonb -> 'posting' ->> 'taxPeriodNu' IS NOT DISTINCT FROM h.tax_period_nu
 AND g.payload::jsonb -> 'posting' ->> 'vatPeriod' IS NOT DISTINCT FROM h.vat_period
 AND g.payload::jsonb -> 'posting' ->> 'vatSheetKind' IS NOT DISTINCT FROM h.vat_sheet_kind
 AND e.value ->> 'bookCode'=h.book_code AND g.payload::jsonb -> 'posting' ->> 'functionalCurrency'=h.functional_currency
 AND g.payload::jsonb -> 'posting' ->> 'reconBridgeCode'=h.recon_bridge_code AND g.payload::jsonb -> 'posting' ->> 'documentId' IS NOT DISTINCT FROM h.document_id
 AND coalesce(e.value ->> 'occurredOn', g.payload::jsonb -> 'posting' ->> 'occurredOn')=h.occurred_on AND g.payload::jsonb -> 'posting' ->> 'docSignedOn'=h.doc_signed_on
 AND g.payload::jsonb -> 'posting' ->> 'edoReceivedOn' IS NOT DISTINCT FROM h.edo_received_on
 AND g.payload::jsonb -> 'posting' ->> 'economicDate'=h.economic_date
 AND (g.payload::jsonb -> 'identities' -> CAST(e.ord-1 AS integer)) -> 'reversal' ->> 'entryId' IS NOT DISTINCT FROM h.reversal_of_id AND (g.payload::jsonb -> 'identities' -> CAST(e.ord-1 AS integer)) -> 'reversal' ->> 'mode' IS NOT DISTINCT FROM h.storno_mode
 AND (g.payload::jsonb -> 'identities' -> CAST(e.ord-1 AS integer)) -> 'reversal' ->> 'scope' IS NOT DISTINCT FROM h.storno_scope
 AND jsonb_array_length(g.payload::jsonb -> 'identities')=h.group_count AND jsonb_array_length(g.payload::jsonb -> 'posting' -> 'entries')=h.group_count
 AND jsonb_array_length(e.value -> 'lines')=(SELECT count(*) FROM fin_journal_line l WHERE l.org_id=h.org_id AND l.entry_id=h.id)
 AND jsonb_array_length(e.value -> 'lines')=jsonb_array_length((g.payload::jsonb -> 'identities' -> CAST(e.ord-1 AS integer)) -> 'lineIds')
 AND jsonb_array_length(e.value -> 'pairs')=jsonb_array_length((g.payload::jsonb -> 'identities' -> CAST(e.ord-1 AS integer)) -> 'pairIds')
 AND jsonb_array_length(e.value -> 'pairs')=(SELECT count(*) FROM fin_journal_corr_pair p WHERE p.org_id=h.org_id AND p.entry_id=h.id)
 AND NOT EXISTS(SELECT 1 FROM jsonb_array_elements(e.value -> 'lines') WITH ORDINALITY AS v(value,ord) WHERE NOT EXISTS(
    SELECT 1 FROM fin_journal_line l WHERE l.org_id=h.org_id AND l.entry_id=h.id AND l.line_no=CAST(v.ord-1 AS integer)+1
    AND l.id=(g.payload::jsonb -> 'identities' -> CAST(e.ord-1 AS integer)) -> 'lineIds' ->> CAST(v.ord-1 AS integer) AND l.account_version_id=v.value -> 'leg' ->> 'accountVersionId'
    AND l.analytic_slice_blake3=(g.payload::jsonb -> 'identities' -> CAST(e.ord-1 AS integer)) -> 'analyticSlices' ->> CAST(v.ord-1 AS integer)
    AND l.side=v.value -> 'leg' ->> 'side' AND l.currency=v.value -> 'leg' -> 'amount' ->> 'currency'
    AND h.functional_currency=v.value -> 'leg' -> 'baseAmount' ->> 'currency' AND h.functional_currency=v.value -> 'nuAmount' ->> 'currency'
    AND CAST(l.amount_minor AS text)=v.value -> 'leg' -> 'amount' ->> 'minor'
    AND CAST(l.base_amount_minor AS text)=v.value -> 'leg' -> 'baseAmount' ->> 'minor'
    AND CAST(l.nu_amount_minor AS text)=v.value -> 'nuAmount' ->> 'minor'
    AND CAST(l.qty_micro AS text)=v.value ->> 'qtyMicro'
    AND l.party_id IS NOT DISTINCT FROM v.value -> 'leg' -> 'hotSlots' ->> 'partyId'
    AND l.contract_id IS NOT DISTINCT FROM v.value -> 'leg' -> 'hotSlots' ->> 'contractId'
    AND l.direction_id IS NOT DISTINCT FROM v.value -> 'leg' -> 'hotSlots' ->> 'directionId'
    AND l.article_id IS NOT DISTINCT FROM v.value -> 'leg' -> 'hotSlots' ->> 'articleId'
    AND l.open_item_id IS NOT DISTINCT FROM v.value -> 'leg' -> 'hotSlots' ->> 'openItemId'
    AND l.dimension_set_id IS NOT DISTINCT FROM v.value ->> 'dimensionSetId'
    AND l.pbu18_origin IS NOT DISTINCT FROM v.value ->> 'pbu18Origin'
    AND l.tax_diff_code IS NOT DISTINCT FROM v.value ->> 'taxDiffCode'
    AND l.tax_calculation_id IS NOT DISTINCT FROM v.value ->> 'taxCalculationId'))
 AND NOT EXISTS(SELECT 1 FROM jsonb_array_elements(e.value -> 'pairs') WITH ORDINALITY AS v(value,ord) WHERE NOT EXISTS(
    SELECT 1 FROM fin_journal_corr_pair p WHERE p.org_id=h.org_id AND p.entry_id=h.id
    AND p.id=(g.payload::jsonb -> 'identities' -> CAST(e.ord-1 AS integer)) -> 'pairIds' ->> CAST(v.ord-1 AS integer)
    AND p.debit_line_no=CAST(v.value ->> 'debitLineNo' AS integer) AND p.credit_line_no=CAST(v.value ->> 'creditLineNo' AS integer)
    AND CAST(p.base_amount_minor AS text)=v.value -> 'baseAmount' ->> 'minor' AND CAST(p.nu_amount_minor AS text)=v.value -> 'nuAmount' ->> 'minor'))
)) THEN RAISE EXCEPTION 'ERR_JOURNAL_SNAPSHOT' USING ERRCODE='23514'; END IF;
RETURN NEW;
END $$;
ALTER FUNCTION axioma.journal_seal_group() OWNER TO axioma_ledger_guard;
REVOKE ALL ON FUNCTION axioma.journal_seal_group() FROM PUBLIC;

CREATE OR REPLACE VIEW public.fx_revaluation_schema_version AS SELECT 1 AS version;
GRANT SELECT ON public.fx_revaluation_schema_version TO axioma_app, axioma_ledger_guard;
