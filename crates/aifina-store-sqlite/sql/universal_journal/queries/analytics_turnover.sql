WITH movements AS (
 SELECT period_id,account_version_id,turnover_dr,turnover_cr FROM rpt_turnover_bucket
 WHERE org_id=?1 AND book_code=?2 AND currency=?3 AND period_id BETWEEN ?4 AND ?5 AND committed_seq<=?6
 UNION ALL
 SELECT d.period_id,d.account_version_id,d.turnover_dr,d.turnover_cr FROM rpt_bucket_delta d
 WHERE org_id=?1 AND book_code=?2 AND currency=?3 AND period_id BETWEEN ?4 AND ?5 AND committed_seq<=?6 AND NOT EXISTS (
   SELECT 1 FROM rpt_turnover_bucket b WHERE b.org_id=d.org_id AND b.entry_id=d.entry_id
   AND b.account_version_id=d.account_version_id)
), leaf AS MATERIALIZED (
 SELECT period_id,account_version_id,sum(turnover_dr) AS dr,sum(turnover_cr) AS cr
 FROM movements GROUP BY period_id,account_version_id
)
SELECT period_id,account_version_id,0 AS grp_mask,dr,cr FROM leaf
UNION ALL SELECT period_id,NULL,1,sum(dr),sum(cr) FROM leaf GROUP BY period_id
UNION ALL SELECT NULL,account_version_id,2,sum(dr),sum(cr) FROM leaf WHERE ?7 GROUP BY account_version_id
UNION ALL SELECT NULL,NULL,3,sum(dr),sum(cr) FROM leaf HAVING count(*)>0
ORDER BY grp_mask,period_id,account_version_id
LIMIT 5001
