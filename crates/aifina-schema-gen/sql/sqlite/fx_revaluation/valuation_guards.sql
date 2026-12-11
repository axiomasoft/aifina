-- SQLite 3.54+ STRICT FX revaluation WORM immutability (`ERR_LEDGER_IMMUTABLE`), trigger-only
-- `fin_open_item` base delta application, KUDIR spread uniqueness, and `fx_revaluation` journal guards.

DROP TRIGGER IF EXISTS trg_sqlite_worm_fin_fx_revaluation_upd;
CREATE TRIGGER trg_sqlite_worm_fin_fx_revaluation_upd
    BEFORE UPDATE ON fin_fx_revaluation
    FOR EACH ROW
BEGIN
    SELECT RAISE(ABORT, 'ERR_LEDGER_IMMUTABLE: UPDATE on fin_fx_revaluation is forbidden');
END;

DROP TRIGGER IF EXISTS trg_sqlite_worm_fin_fx_revaluation_del;
CREATE TRIGGER trg_sqlite_worm_fin_fx_revaluation_del
    BEFORE DELETE ON fin_fx_revaluation
    FOR EACH ROW
BEGIN
    SELECT RAISE(ABORT, 'ERR_LEDGER_IMMUTABLE: DELETE on fin_fx_revaluation is forbidden');
END;

DROP TRIGGER IF EXISTS trg_sqlite_fin_fx_revaluation_before;
CREATE TRIGGER trg_sqlite_fin_fx_revaluation_before
    BEFORE INSERT ON fin_fx_revaluation
    FOR EACH ROW
BEGIN
    SELECT RAISE(ABORT, 'ERR_FX_ENTRY_BOOK_MISMATCH')
    WHERE NEW.bu_entry_id IS NOT NULL
      AND NOT EXISTS (
          SELECT 1 FROM fin_journal_entry e
          WHERE e.org_id = NEW.org_id AND e.id = NEW.bu_entry_id AND e.book_code = NEW.book_code
      );
    SELECT RAISE(ABORT, 'ERR_FX_ENTRY_BOOK_MISMATCH')
    WHERE NEW.nu_entry_id IS NOT NULL
      AND NOT EXISTS (
          SELECT 1 FROM fin_journal_entry e
          WHERE e.org_id = NEW.org_id AND e.id = NEW.nu_entry_id AND e.book_code = NEW.book_code
      );
    SELECT RAISE(ABORT, 'ERR_FX_REVERSAL_MISMATCH')
    WHERE NEW.reversal_of_id IS NOT NULL
      AND NOT EXISTS (
          SELECT 1 FROM fin_fx_revaluation r
          WHERE r.org_id = NEW.org_id AND r.id = NEW.reversal_of_id AND r.book_code = NEW.book_code
      );
END;

DROP TRIGGER IF EXISTS trg_sqlite_fin_fx_revaluation_apply_delta;
CREATE TRIGGER trg_sqlite_fin_fx_revaluation_apply_delta
    AFTER INSERT ON fin_fx_revaluation
    FOR EACH ROW
    WHEN NEW.open_item_id IS NOT NULL AND (NEW.delta_bu_minor <> 0 OR NEW.delta_nu_base_minor <> 0)
BEGIN
    SELECT RAISE(ABORT, 'ERR_FX_STALE_OPEN_ITEM_BASE')
    WHERE NOT EXISTS (
        SELECT 1 FROM fin_open_item oi
        WHERE oi.org_id = NEW.org_id
          AND oi.id = NEW.open_item_id
          AND oi.book_code = NEW.book_code
          AND oi.open_bu_base_minor = NEW.prev_bu_base_minor
          AND oi.open_nu_base_minor = NEW.prev_nu_base_minor
    );
    UPDATE fin_open_item
    SET
        open_bu_base_minor = open_bu_base_minor + NEW.delta_bu_minor,
        open_nu_base_minor = open_nu_base_minor + NEW.delta_nu_base_minor,
        updated_at = NEW.created_at_ms
    WHERE org_id = NEW.org_id
      AND id = NEW.open_item_id
      AND book_code = NEW.book_code;
END;

CREATE UNIQUE INDEX IF NOT EXISTS sync_outbox_kudir_source_uq
    ON sync_outbox (org_id, item_type, aggregate_id)
    WHERE item_type = 'tax.kudir.fx_spread';

DROP TRIGGER IF EXISTS journal_line_guard;
CREATE TRIGGER journal_line_guard BEFORE INSERT ON fin_journal_line FOR EACH ROW BEGIN
SELECT RAISE(ABORT,'ERR_JOURNAL_LINE_HEADER') WHERE NOT EXISTS(
    SELECT 1 FROM fin_journal_entry e
    WHERE e.org_id=NEW.org_id AND e.id=NEW.entry_id AND e.book_code=NEW.book_code
      AND e.is_sensitive_entry=NEW.is_sensitive_entry AND e.recon_bridge_code=NEW.recon_bridge_code
      AND (
        (e.entry_kind='settlement_reclass' AND e.is_red_storno=0 AND e.reversal_of_id IS NULL AND NEW.is_red_storno=(NEW.storno_of_line_id IS NOT NULL))
        OR (e.entry_kind<>'settlement_reclass' AND e.is_red_storno=NEW.is_red_storno AND (e.reversal_of_id IS NULL)=(NEW.storno_of_line_id IS NULL))
      )
);
SELECT RAISE(ABORT,'ERR_ENTRY_ALREADY_SEALED') WHERE EXISTS(SELECT 1 FROM fin_entry_seal WHERE org_id=NEW.org_id AND entry_id=NEW.entry_id);
SELECT RAISE(ABORT,'ERR_JOURNAL_SIGN') WHERE (NEW.amount_minor=0 AND NEW.base_amount_minor=0 AND NEW.nu_amount_minor=0 AND NEW.qty_micro=0) OR ((NEW.is_red_storno AND NEW.amount_minor>0) OR (NOT NEW.is_red_storno AND NEW.amount_minor<0) OR (NEW.is_red_storno AND NEW.base_amount_minor>0) OR (NOT NEW.is_red_storno AND NEW.base_amount_minor<0) OR (NEW.is_red_storno AND NEW.nu_amount_minor>0) OR (NOT NEW.is_red_storno AND NEW.nu_amount_minor<0) OR (NEW.is_red_storno AND NEW.qty_micro>0) OR (NOT NEW.is_red_storno AND NEW.qty_micro<0));
SELECT RAISE(ABORT,'ERR_ACCOUNT_VERSION_MISSING') WHERE NOT EXISTS(SELECT 1 FROM fin_account_version v JOIN fin_account a ON a.org_id=v.org_id AND a.id=v.account_id JOIN fin_journal_entry e ON e.org_id=NEW.org_id AND e.id=NEW.entry_id AND e.book_code=NEW.book_code
 WHERE v.org_id=NEW.org_id AND v.id=NEW.account_version_id AND v.is_postable AND a.book_scope IN ('SHARED',NEW.book_code)
 AND (NEW.storno_of_line_id IS NOT NULL OR (v.valid_from<=e.occurred_on AND (v.valid_to IS NULL OR v.valid_to>e.occurred_on) AND v.recorded_at<=e.posted_at AND (v.superseded_at IS NULL OR v.superseded_at>e.posted_at))));
SELECT RAISE(ABORT,'ERR_NU_NOT_TRACKED_ON_ACCOUNT') WHERE NEW.nu_amount_minor<>0 AND (NEW.book_code<>'RSBU' OR NOT EXISTS(SELECT 1 FROM fin_journal_entry h WHERE h.org_id=NEW.org_id AND h.id=NEW.entry_id AND h.tax_period_nu IS NOT NULL) OR (NOT EXISTS(SELECT 1 FROM fin_account_version WHERE org_id=NEW.org_id AND id=NEW.account_version_id AND is_tax_tracked_nu) AND NOT EXISTS(SELECT 1 FROM fin_journal_entry h WHERE h.org_id=NEW.org_id AND h.id=NEW.entry_id AND (h.entry_kind='fx_revaluation' OR (h.reversal_of_id IS NOT NULL AND EXISTS(SELECT 1 FROM fin_journal_entry o WHERE o.org_id=h.org_id AND o.id=h.reversal_of_id AND o.entry_kind='fx_revaluation'))))));
SELECT RAISE(ABORT,'ERR_SENSITIVE_ASYMMETRY') WHERE NOT NEW.is_sensitive_entry AND EXISTS(SELECT 1 FROM ref_article WHERE org_id=NEW.org_id AND id=NEW.article_id AND is_sensitive);
END;

DROP TRIGGER IF EXISTS journal_seal_group;
-- Validate the snapshot after the common balance guard has admitted the seal.
CREATE TRIGGER journal_seal_group AFTER INSERT ON fin_entry_seal FOR EACH ROW BEGIN
SELECT RAISE(ABORT,'ERR_CORR_PAIR_SUM_MISMATCH') WHERE EXISTS(SELECT 1 FROM fin_journal_line l WHERE l.org_id=NEW.org_id AND l.entry_id=NEW.entry_id AND l.base_amount_minor<>coalesce((SELECT sum(p.base_amount_minor) FROM fin_journal_corr_pair p WHERE p.org_id=l.org_id AND p.entry_id=l.entry_id AND ((l.side='debit' AND p.debit_line_no=l.line_no) OR (l.side='credit' AND p.credit_line_no=l.line_no))),0));
SELECT RAISE(ABORT,'ERR_FULL_STORNO_INCOMPLETE') WHERE EXISTS(SELECT 1 FROM fin_journal_entry h JOIN fin_journal_line o ON o.org_id=h.org_id AND o.entry_id=h.reversal_of_id WHERE h.org_id=NEW.org_id AND h.id=NEW.entry_id AND h.storno_scope='full' AND NOT EXISTS(SELECT 1 FROM fin_journal_line l WHERE l.org_id=h.org_id AND l.entry_id=h.id AND l.storno_of_line_id=o.id AND abs(l.amount_minor)=o.amount_minor AND abs(l.base_amount_minor)=o.base_amount_minor AND abs(l.nu_amount_minor)=o.nu_amount_minor AND abs(l.qty_micro)=o.qty_micro));
SELECT RAISE(ABORT,'ERR_RECON_BRIDGE_VIOLATION') WHERE EXISTS(SELECT 1 FROM fin_journal_entry h WHERE h.org_id=NEW.org_id AND h.id=NEW.entry_id AND (
 NOT (
  (h.exact_emissions='["RSBU"]' AND h.group_count=1 AND h.recon_bridge_code IN ('CURRENT_PROFIT_TAX','TAX_TEMPORARY_DIFF','VALUATION_POLICY_DIFF')
   AND (h.entry_kind IN ('fx_revaluation','month_close','year_reformation') OR (h.entry_kind='regular' AND h.is_sensitive_entry=1) OR (h.reversal_of_id IS NOT NULL AND EXISTS(SELECT 1 FROM fin_journal_entry o WHERE o.org_id=h.org_id AND o.id=h.reversal_of_id AND (o.entry_kind IN ('fx_revaluation','month_close','year_reformation') OR o.is_sensitive_entry=1)))))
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
 WHERE e.org_id=h.org_id AND e.posting_group_id=h.posting_group_id AND v.is_pre_tax_profit),0))));
SELECT RAISE(ABORT,'ERR_JOURNAL_SNAPSHOT') WHERE EXISTS(SELECT 1 FROM fin_journal_entry h WHERE h.org_id=NEW.org_id AND h.id=NEW.entry_id AND NOT EXISTS(
 SELECT 1 FROM fin_posting_group g CROSS JOIN json_each(g.payload -> 'posting' -> 'entries') AS e
 WHERE g.org_id=h.org_id AND g.id=h.posting_group_id AND g.payload ->> 'id'=g.id AND g.id LIKE 'jrn\_%' ESCAPE '\'
 AND g.payload -> 'identities' -> 0 ->> 'id'=g.entry_id AND (g.payload -> 'identities' -> CAST(e.key AS integer)) ->> 'id'=h.id
 AND g.payload -> 'posting' ->> 'taxPeriodNu' IS h.tax_period_nu
 AND g.payload -> 'posting' ->> 'vatPeriod' IS h.vat_period
 AND g.payload -> 'posting' ->> 'vatSheetKind' IS h.vat_sheet_kind
 AND e.value ->> 'bookCode'=h.book_code AND g.payload -> 'posting' ->> 'functionalCurrency'=h.functional_currency
 AND g.payload -> 'posting' ->> 'reconBridgeCode'=h.recon_bridge_code AND g.payload -> 'posting' ->> 'documentId' IS h.document_id
 AND coalesce(e.value ->> 'occurredOn', g.payload -> 'posting' ->> 'occurredOn')=h.occurred_on AND g.payload -> 'posting' ->> 'docSignedOn'=h.doc_signed_on
 AND g.payload -> 'posting' ->> 'edoReceivedOn' IS h.edo_received_on
 AND g.payload -> 'posting' ->> 'economicDate'=h.economic_date
 AND (g.payload -> 'identities' -> CAST(e.key AS integer)) -> 'reversal' ->> 'entryId' IS h.reversal_of_id AND (g.payload -> 'identities' -> CAST(e.key AS integer)) -> 'reversal' ->> 'mode' IS h.storno_mode
 AND (g.payload -> 'identities' -> CAST(e.key AS integer)) -> 'reversal' ->> 'scope' IS h.storno_scope
 AND json_array_length(g.payload -> 'identities')=h.group_count AND json_array_length(g.payload -> 'posting' -> 'entries')=h.group_count
 AND json_array_length(e.value -> 'lines')=(SELECT count(*) FROM fin_journal_line l WHERE l.org_id=h.org_id AND l.entry_id=h.id)
 AND json_array_length(e.value -> 'lines')=json_array_length((g.payload -> 'identities' -> CAST(e.key AS integer)) -> 'lineIds')
 AND json_array_length(e.value -> 'pairs')=json_array_length((g.payload -> 'identities' -> CAST(e.key AS integer)) -> 'pairIds')
 AND json_array_length(e.value -> 'pairs')=(SELECT count(*) FROM fin_journal_corr_pair p WHERE p.org_id=h.org_id AND p.entry_id=h.id)
 AND NOT EXISTS(SELECT 1 FROM json_each(e.value -> 'lines') AS v WHERE NOT EXISTS(
    SELECT 1 FROM fin_journal_line l WHERE l.org_id=h.org_id AND l.entry_id=h.id AND l.line_no=CAST(v.key AS integer)+1
    AND l.id=(g.payload -> 'identities' -> CAST(e.key AS integer)) -> 'lineIds' ->> CAST(v.key AS integer) AND l.account_version_id=v.value -> 'leg' ->> 'accountVersionId'
    AND l.analytic_slice_blake3=(g.payload -> 'identities' -> CAST(e.key AS integer)) -> 'analyticSlices' ->> CAST(v.key AS integer)
    AND l.side=v.value -> 'leg' ->> 'side' AND l.currency=v.value -> 'leg' -> 'amount' ->> 'currency'
    AND h.functional_currency=v.value -> 'leg' -> 'baseAmount' ->> 'currency' AND h.functional_currency=v.value -> 'nuAmount' ->> 'currency'
    AND CAST(l.amount_minor AS text)=v.value -> 'leg' -> 'amount' ->> 'minor'
    AND CAST(l.base_amount_minor AS text)=v.value -> 'leg' -> 'baseAmount' ->> 'minor'
    AND CAST(l.nu_amount_minor AS text)=v.value -> 'nuAmount' ->> 'minor'
    AND CAST(l.qty_micro AS text)=v.value ->> 'qtyMicro'
    AND l.party_id IS v.value -> 'leg' -> 'hotSlots' ->> 'partyId'
    AND l.contract_id IS v.value -> 'leg' -> 'hotSlots' ->> 'contractId'
    AND l.direction_id IS v.value -> 'leg' -> 'hotSlots' ->> 'directionId'
    AND l.article_id IS v.value -> 'leg' -> 'hotSlots' ->> 'articleId'
    AND l.open_item_id IS v.value -> 'leg' -> 'hotSlots' ->> 'openItemId'
    AND l.dimension_set_id IS v.value ->> 'dimensionSetId'
    AND l.pbu18_origin IS v.value ->> 'pbu18Origin'
    AND l.tax_diff_code IS v.value ->> 'taxDiffCode'
    AND l.tax_calculation_id IS v.value ->> 'taxCalculationId'))
 AND NOT EXISTS(SELECT 1 FROM json_each(e.value -> 'pairs') AS v WHERE NOT EXISTS(
    SELECT 1 FROM fin_journal_corr_pair p WHERE p.org_id=h.org_id AND p.entry_id=h.id
    AND p.id=(g.payload -> 'identities' -> CAST(e.key AS integer)) -> 'pairIds' ->> CAST(v.key AS integer)
    AND p.debit_line_no=CAST(v.value ->> 'debitLineNo' AS integer) AND p.credit_line_no=CAST(v.value ->> 'creditLineNo' AS integer)
    AND CAST(p.base_amount_minor AS text)=v.value -> 'baseAmount' ->> 'minor' AND CAST(p.nu_amount_minor AS text)=v.value -> 'nuAmount' ->> 'minor'))
));
END;
