SELECT (
    jsonb_build_object(
        'id', r.id, 'orgId', r.org_id, 'bookCode', r.book_code, 'revalTrigger', r.reval_trigger,
        'evalDate', r.eval_date, 'closeRunId', r.close_run_id, 'sourceId', r.source_id,
        'reversalOfId', r.reversal_of_id, 'accountVersionId', r.account_version_id,
        'openItemId', r.open_item_id, 'contractFxRuleId', r.contract_fx_rule_id,
        'rateRef', r.rate_ref, 'rateDate', r.rate_date, 'currency', r.currency,
        'functionalCurrency', r.functional_currency,
        'foreignAmount', jsonb_build_object('minor', r.foreign_amount_minor::text, 'currency', r.currency)
    ) || jsonb_build_object(
        'prevRateNano', r.prev_rate_nano, 'newRateNano', r.new_rate_nano, 'unitScale', r.unit_scale,
        'prevBuBase', jsonb_build_object('minor', r.prev_bu_base_minor::text, 'currency', r.functional_currency),
        'newBuBase', jsonb_build_object('minor', r.new_bu_base_minor::text, 'currency', r.functional_currency),
        'deltaBu', jsonb_build_object('minor', r.delta_bu_minor::text, 'currency', r.functional_currency),
        'prevNuBase', jsonb_build_object('minor', r.prev_nu_base_minor::text, 'currency', r.functional_currency),
        'newNuBase', jsonb_build_object('minor', r.new_nu_base_minor::text, 'currency', r.functional_currency),
        'deltaNuBase', jsonb_build_object('minor', r.delta_nu_base_minor::text, 'currency', r.functional_currency),
        'settledNuHist', jsonb_build_object('minor', r.settled_nu_hist_minor::text, 'currency', r.functional_currency),
        'deltaNuRealized', jsonb_build_object('minor', r.delta_nu_realized_minor::text, 'currency', r.functional_currency),
        'buEntryId', r.bu_entry_id, 'nuEntryId', r.nu_entry_id,
        'packSha256', r.pack_sha256, 'ruleSnapshotHash', r.rule_snapshot_hash, 'createdAtMs', r.created_at_ms
    )
)::text AS rec_json
FROM public.fin_fx_revaluation r
WHERE r.org_id = $1
  AND r.reversal_of_id IS NULL
  AND ($2::text IS NULL OR r.book_code = $2)
  AND ($3::text IS NULL OR r.eval_date = $3)
  AND ($4::text IS NULL OR r.reval_trigger = $4)
  AND ($5::text IS NULL OR r.close_run_id = $5)
  AND ($6::text IS NULL OR r.source_id = $6)
  AND NOT EXISTS (
      SELECT 1 FROM public.fin_fx_revaluation rev
      WHERE rev.org_id = r.org_id AND rev.reversal_of_id = r.id
  )
ORDER BY r.id DESC;
