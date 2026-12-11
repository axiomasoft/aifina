DROP TRIGGER IF EXISTS journal_seal_group;
-- Validate the snapshot after the common balance guard has admitted the seal.
CREATE TRIGGER journal_seal_group AFTER INSERT ON fin_entry_seal FOR EACH ROW BEGIN
SELECT RAISE(ABORT,'ERR_CORR_PAIR_SUM_MISMATCH') WHERE EXISTS(SELECT 1 FROM fin_journal_line l WHERE l.org_id=NEW.org_id AND l.entry_id=NEW.entry_id AND l.base_amount_minor<>coalesce((SELECT sum(p.base_amount_minor) FROM fin_journal_corr_pair p WHERE p.org_id=l.org_id AND p.entry_id=l.entry_id AND ((l.side='debit' AND p.debit_line_no=l.line_no) OR (l.side='credit' AND p.credit_line_no=l.line_no))),0));
SELECT RAISE(ABORT,'ERR_FULL_STORNO_INCOMPLETE') WHERE EXISTS(SELECT 1 FROM fin_journal_entry h JOIN fin_journal_line o ON o.org_id=h.org_id AND o.entry_id=h.reversal_of_id WHERE h.org_id=NEW.org_id AND h.id=NEW.entry_id AND h.storno_scope='full' AND NOT EXISTS(SELECT 1 FROM fin_journal_line l WHERE l.org_id=h.org_id AND l.entry_id=h.id AND l.storno_of_line_id=o.id AND abs(l.amount_minor)=o.amount_minor AND abs(l.base_amount_minor)=o.base_amount_minor AND abs(l.nu_amount_minor)=o.nu_amount_minor AND abs(l.qty_micro)=o.qty_micro));
SELECT RAISE(ABORT,'ERR_RECON_BRIDGE_VIOLATION') WHERE EXISTS(SELECT 1 FROM fin_journal_entry h WHERE h.org_id=NEW.org_id AND h.id=NEW.entry_id AND (
 h.exact_emissions<>CASE h.recon_bridge_code WHEN 'SCOPE_MGMT_ONLY' THEN '["MGMT"]' WHEN 'INTERCOMPANY_ELIMINATION' THEN '["MGMT_ELIM"]' ELSE '["RSBU","MGMT"]' END OR
 h.group_count<>CASE WHEN h.recon_bridge_code IN ('SCOPE_MGMT_ONLY','INTERCOMPANY_ELIMINATION') THEN 1 ELSE 2 END OR h.group_count<>(SELECT count(*) FROM fin_journal_entry e WHERE e.org_id=h.org_id AND e.posting_group_id=h.posting_group_id)
 OR EXISTS(SELECT 1 FROM fin_journal_entry e WHERE e.org_id=h.org_id AND e.posting_group_id=h.posting_group_id AND (e.functional_currency<>h.functional_currency OR
 CASE h.recon_bridge_code WHEN 'SCOPE_MGMT_ONLY' THEN e.book_code<>'MGMT' WHEN 'INTERCOMPANY_ELIMINATION' THEN e.book_code<>'MGMT_ELIM' ELSE e.book_code NOT IN ('RSBU','MGMT') END))
 OR (h.recon_bridge_code IN ('IDENTICAL','VAT_EXTRACTION_BRIDGE','TAX_NON_DEDUCTIBLE_PERM') AND 0<>coalesce((SELECT sum(l.base_amount_minor * CASE WHEN l.side='credit' THEN 1 ELSE -1 END * CASE WHEN e.book_code='MGMT' THEN 1 ELSE -1 END)
 FROM fin_journal_entry e JOIN fin_journal_line l ON l.org_id=e.org_id AND l.entry_id=e.id JOIN fin_account_version v ON v.org_id=l.org_id AND v.id=l.account_version_id
 WHERE e.org_id=h.org_id AND e.posting_group_id=h.posting_group_id AND v.is_pre_tax_profit),0))));SELECT RAISE(ABORT,'ERR_JOURNAL_SNAPSHOT') WHERE EXISTS(SELECT 1 FROM fin_journal_entry h WHERE h.org_id=NEW.org_id AND h.id=NEW.entry_id AND NOT EXISTS(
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
