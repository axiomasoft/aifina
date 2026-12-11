SELECT
    av.id, av.account_id, a.book_scope, av.code, av.name_i18n, av.parent_path,
    av.account_class, av.account_kind, av.is_postable, av.disallow_negative_balance,
    av.is_tax_tracked_nu, av.fx_reval_mode, av.pbu18_category, av.subkonto_schema,
    CASE WHEN av.is_pre_tax_profit THEN 'pre_tax_profit' ELSE av.reporting_role END AS reporting_role, av.valid_from, av.valid_to, av.recorded_at,
    av.superseded_at, av.superseded_by_id
FROM public.fin_account_version av
JOIN public.fin_account a ON a.org_id = av.org_id AND a.id = av.account_id
WHERE av.org_id = $1
  AND a.book_scope = $2
  AND a.code = $3
  AND av.valid_from <= $4
  AND (av.valid_to IS NULL OR $4 < av.valid_to)
  AND av.recorded_at <= $5
  AND (av.superseded_at IS NULL OR $5 < av.superseded_at)
ORDER BY av.recorded_at DESC, av.id DESC
LIMIT 1;
