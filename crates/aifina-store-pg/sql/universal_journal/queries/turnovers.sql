WITH buckets AS (
 SELECT book_code,period_id,account_version_id,slice_key AS slice,turnover_dr,turnover_cr FROM rpt_rollup_account_day WHERE org_id=$1 AND currency=$2 AND (NOT is_sensitive_entry OR $3) AND (direction_id IS NULL OR $4='*' OR direction_id=ANY(string_to_array($4,','))) AND $5='account_day'
 UNION ALL
 SELECT book_code,period_id,account_version_id,analytic_slice_blake3 AS slice,turnover_dr,turnover_cr FROM rpt_rollup_analytic_month WHERE org_id=$1 AND currency=$2 AND (NOT is_sensitive_entry OR $3) AND (direction_id IS NULL OR $4='*' OR direction_id=ANY(string_to_array($4,','))) AND $5='analytic_month'
 UNION ALL
 SELECT book_code,period_id,account_version_id,credit_account_ver_id AS slice,turnover_dr,turnover_cr FROM rpt_rollup_corr_month WHERE org_id=$1 AND currency=$2 AND (NOT is_sensitive_entry OR $3) AND (direction_id IS NULL OR $4='*' OR direction_id=ANY(string_to_array($4,','))) AND $5='corr_month'
)
SELECT book_code,period_id,account_version_id,slice,CAST(sum(turnover_dr) AS TEXT),CAST(sum(turnover_cr) AS TEXT) FROM buckets
GROUP BY book_code,period_id,account_version_id,slice HAVING sum(turnover_dr)<>0 OR sum(turnover_cr)<>0 ORDER BY book_code,period_id,account_version_id,slice;
