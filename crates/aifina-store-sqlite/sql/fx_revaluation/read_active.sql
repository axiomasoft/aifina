SELECT json_object(
    'id', r.id, 'orgId', r.org_id, 'bookCode', r.book_code, 'revalTrigger', r.reval_trigger,
    'evalDate', r.eval_date, 'closeRunId', r.close_run_id, 'sourceId', r.source_id,
    'reversalOfId', r.reversal_of_id, 'accountVersionId', r.account_version_id,
    'openItemId', r.open_item_id, 'contractFxRuleId', r.contract_fx_rule_id,
    'rateRef', r.rate_ref, 'rateDate', r.rate_date, 'currency', r.currency,
    'functionalCurrency', r.functional_currency,
    'foreignAmount', json_object('minor', CAST(r.foreign_amount_minor AS TEXT), 'currency', r.currency),
    'prevRateNano', r.prev_rate_nano, 'newRateNano', r.new_rate_nano, 'unitScale', r.unit_scale,
    'prevBuBase', json_object('minor', CAST(r.prev_bu_base_minor AS TEXT), 'currency', r.functional_currency),
    'newBuBase', json_object('minor', CAST(r.new_bu_base_minor AS TEXT), 'currency', r.functional_currency),
    'deltaBu', json_object('minor', CAST(r.delta_bu_minor AS TEXT), 'currency', r.functional_currency),
    'prevNuBase', json_object('minor', CAST(r.prev_nu_base_minor AS TEXT), 'currency', r.functional_currency),
    'newNuBase', json_object('minor', CAST(r.new_nu_base_minor AS TEXT), 'currency', r.functional_currency),
    'deltaNuBase', json_object('minor', CAST(r.delta_nu_base_minor AS TEXT), 'currency', r.functional_currency),
    'settledNuHist', json_object('minor', CAST(r.settled_nu_hist_minor AS TEXT), 'currency', r.functional_currency),
    'deltaNuRealized', json_object('minor', CAST(r.delta_nu_realized_minor AS TEXT), 'currency', r.functional_currency),
    'buEntryId', r.bu_entry_id, 'nuEntryId', r.nu_entry_id,
    'packSha256', r.pack_sha256, 'ruleSnapshotHash', r.rule_snapshot_hash, 'createdAtMs', r.created_at_ms
)
FROM fin_fx_revaluation r
WHERE r.org_id = ?1
  AND r.reversal_of_id IS NULL
  AND (?2 IS NULL OR r.book_code = ?2)
  AND (?3 IS NULL OR r.eval_date = ?3)
  AND (?4 IS NULL OR r.reval_trigger = ?4)
  AND (?5 IS NULL OR r.close_run_id = ?5)
  AND (?6 IS NULL OR r.source_id = ?6)
  AND NOT EXISTS (
      SELECT 1 FROM fin_fx_revaluation rev
      WHERE rev.org_id = r.org_id AND rev.reversal_of_id = r.id
  )
ORDER BY r.id DESC;
