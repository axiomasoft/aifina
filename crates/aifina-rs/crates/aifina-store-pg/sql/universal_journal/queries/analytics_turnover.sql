WITH movements AS (
 SELECT period_id,account_version_id,turnover_dr,turnover_cr FROM rpt_turnover_bucket
 WHERE org_id=$1 AND book_code=$2 AND currency=$3 AND period_id BETWEEN $4 AND $5 AND committed_seq<=$6
 UNION ALL
 SELECT d.period_id,d.account_version_id,d.turnover_dr,d.turnover_cr FROM rpt_bucket_delta d
 WHERE org_id=$1 AND book_code=$2 AND currency=$3 AND period_id BETWEEN $4 AND $5 AND committed_seq<=$6 AND NOT EXISTS (
   SELECT 1 FROM rpt_turnover_bucket b WHERE b.org_id=d.org_id AND b.entry_id=d.entry_id
   AND b.account_version_id=d.account_version_id)
), leaf AS MATERIALIZED (
 SELECT period_id,account_version_id,sum(turnover_dr) AS dr,sum(turnover_cr) AS cr
 FROM movements GROUP BY period_id,account_version_id
)
SELECT period_id,account_version_id,GROUPING(period_id,account_version_id) AS grp_mask,
 CAST(sum(dr) AS BIGINT),CAST(sum(cr) AS BIGINT)
FROM leaf GROUP BY ROLLUP(period_id,account_version_id)
HAVING count(*)>0
ORDER BY grp_mask,period_id,account_version_id
LIMIT 5001
