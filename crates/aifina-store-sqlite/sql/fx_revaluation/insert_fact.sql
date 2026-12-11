INSERT INTO fin_fx_revaluation (
    id, org_id, book_code, reval_trigger, eval_date, close_run_id, source_id, reversal_of_id,
    account_version_id, open_item_id, contract_fx_rule_id, rate_ref, rate_date, currency,
    functional_currency, foreign_amount_minor, prev_rate_nano, new_rate_nano, unit_scale,
    prev_bu_base_minor, new_bu_base_minor, delta_bu_minor, prev_nu_base_minor, new_nu_base_minor,
    delta_nu_base_minor, settled_nu_hist_minor, delta_nu_realized_minor, bu_entry_id, nu_entry_id,
    pack_sha256, rule_snapshot_hash, created_at_ms
)
SELECT
    ?1->>'id', ?1->>'orgId', ?1->>'bookCode', ?1->>'revalTrigger', ?1->>'evalDate', ?1->>'closeRunId',
    ?1->>'sourceId', ?1->>'reversalOfId', ?1->>'accountVersionId', ?1->>'openItemId', ?1->>'contractFxRuleId',
    ?1->>'rateRef', ?1->>'rateDate', ?1->>'currency', ?1->>'functionalCurrency',
    CAST(?1->'foreignAmount'->>'minor' AS INTEGER), CAST(?1->>'prevRateNano' AS INTEGER),
    CAST(?1->>'newRateNano' AS INTEGER), CAST(?1->>'unitScale' AS INTEGER),
    CAST(?1->'prevBuBase'->>'minor' AS INTEGER), CAST(?1->'newBuBase'->>'minor' AS INTEGER),
    CAST(?1->'deltaBu'->>'minor' AS INTEGER), CAST(?1->'prevNuBase'->>'minor' AS INTEGER),
    CAST(?1->'newNuBase'->>'minor' AS INTEGER), CAST(?1->'deltaNuBase'->>'minor' AS INTEGER),
    CAST(?1->'settledNuHist'->>'minor' AS INTEGER), CAST(?1->'deltaNuRealized'->>'minor' AS INTEGER),
    ?1->>'buEntryId', ?1->>'nuEntryId', ?1->>'packSha256', ?1->>'ruleSnapshotHash',
    CAST(?1->>'createdAtMs' AS INTEGER);
