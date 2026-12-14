SELECT
    av.id, av.account_id, a.book_scope, av.code, av.name_i18n, av.parent_path,
    av.account_class, av.account_kind, av.is_postable, av.disallow_negative_balance,
    av.is_tax_tracked_nu, av.fx_reval_mode, av.pbu18_category, av.subkonto_schema,
    CASE WHEN av.is_pre_tax_profit THEN 'pre_tax_profit' ELSE av.reporting_role END AS reporting_role, av.valid_from, av.valid_to, av.recorded_at,
    av.superseded_at, av.superseded_by_id
FROM fin_account_version av
JOIN fin_account a ON a.org_id = av.org_id AND a.id = av.account_id
WHERE av.org_id = ?1 AND av.id IN (SELECT value FROM json_each(?2));
