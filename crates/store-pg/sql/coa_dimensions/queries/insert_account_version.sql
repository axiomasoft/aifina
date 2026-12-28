INSERT INTO public.fin_account_version (
    id, org_id, created_at, account_id, code, account_class, account_kind,
    is_postable, name_i18n, parent_path, valid_from, valid_to, recorded_at,
    disallow_negative_balance, is_tax_tracked_nu, fx_reval_mode, pbu18_category,
    subkonto_schema, reporting_role, is_pre_tax_profit
) VALUES (
    $1, $2, $3, $4, $5, $6, $7,
    $8, $9, $10, $11, $12, $13,
    $14, $15, $16, $17,
    $18, CASE WHEN $19 = 'pre_tax_profit' THEN 'none' ELSE $19 END, $19 = 'pre_tax_profit'
);
