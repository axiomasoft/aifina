WITH d AS (SELECT $1::text::jsonb AS j)
INSERT INTO public.fin_fx_revaluation (
    id, org_id, book_code, reval_trigger, eval_date, close_run_id, source_id, reversal_of_id,
    account_version_id, open_item_id, contract_fx_rule_id, rate_ref, rate_date, currency,
    functional_currency, foreign_amount_minor, prev_rate_nano, new_rate_nano, unit_scale,
    prev_bu_base_minor, new_bu_base_minor, delta_bu_minor, prev_nu_base_minor, new_nu_base_minor,
    delta_nu_base_minor, settled_nu_hist_minor, delta_nu_realized_minor, bu_entry_id, nu_entry_id,
    pack_sha256, rule_snapshot_hash, created_at_ms
)
SELECT
    j->>'id', j->>'orgId', j->>'bookCode', j->>'revalTrigger', j->>'evalDate', j->>'closeRunId',
    j->>'sourceId', j->>'reversalOfId', j->>'accountVersionId', j->>'openItemId', j->>'contractFxRuleId',
    j->>'rateRef', j->>'rateDate', j->>'currency', j->>'functionalCurrency',
    CAST(j->'foreignAmount'->>'minor' AS BIGINT), CAST(j->>'prevRateNano' AS BIGINT),
    CAST(j->>'newRateNano' AS BIGINT), CAST(j->>'unitScale' AS BIGINT),
    CAST(j->'prevBuBase'->>'minor' AS BIGINT), CAST(j->'newBuBase'->>'minor' AS BIGINT),
    CAST(j->'deltaBu'->>'minor' AS BIGINT), CAST(j->'prevNuBase'->>'minor' AS BIGINT),
    CAST(j->'newNuBase'->>'minor' AS BIGINT), CAST(j->'deltaNuBase'->>'minor' AS BIGINT),
    CAST(j->'settledNuHist'->>'minor' AS BIGINT), CAST(j->'deltaNuRealized'->>'minor' AS BIGINT),
    j->>'buEntryId', j->>'nuEntryId', j->>'packSha256', j->>'ruleSnapshotHash',
    CAST(j->>'createdAtMs' AS BIGINT)
FROM d;
