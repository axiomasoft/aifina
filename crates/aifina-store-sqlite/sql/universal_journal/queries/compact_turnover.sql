WITH pending AS MATERIALIZED (
 SELECT d.entry_id,d.account_version_id
 FROM rpt_bucket_delta d
 WHERE d.org_id=?1 AND NOT EXISTS (
   SELECT 1 FROM rpt_turnover_bucket b WHERE b.org_id=d.org_id AND b.entry_id=d.entry_id
   AND b.account_version_id=d.account_version_id)
 GROUP BY d.entry_id,d.account_version_id ORDER BY d.entry_id,d.account_version_id LIMIT 256
)
INSERT INTO rpt_turnover_bucket(org_id,entry_id,account_version_id,book_code,period_id,currency,
 turnover_dr,turnover_cr,committed_seq,stripe,is_sensitive_entry,direction_id)
SELECT d.org_id,d.entry_id,d.account_version_id,d.book_code,d.period_id,d.currency,
 sum(d.turnover_dr),sum(d.turnover_cr),d.committed_seq,d.stripe,d.is_sensitive_entry,d.direction_id
FROM rpt_bucket_delta d JOIN pending USING(entry_id,account_version_id)
WHERE d.org_id=?1
GROUP BY d.org_id,d.entry_id,d.account_version_id,d.book_code,d.period_id,d.currency,
 d.committed_seq,d.stripe,d.is_sensitive_entry,d.direction_id
ORDER BY d.entry_id,d.account_version_id ON CONFLICT DO NOTHING;
