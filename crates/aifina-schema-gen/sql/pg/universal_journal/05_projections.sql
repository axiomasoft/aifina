CREATE INDEX IF NOT EXISTS rpt_account_day_period_idx ON rpt_rollup_account_day(org_id,book_code,period_id,account_version_id);
CREATE INDEX IF NOT EXISTS rpt_analytic_month_period_idx ON rpt_rollup_analytic_month(org_id,book_code,period_id,account_version_id);
CREATE INDEX IF NOT EXISTS rpt_corr_month_period_idx ON rpt_rollup_corr_month(org_id,book_code,period_id,account_version_id);

DROP POLICY IF EXISTS journal_group_directions ON fin_posting_group;
CREATE POLICY journal_group_directions ON fin_posting_group AS RESTRICTIVE FOR SELECT TO axioma_app USING (
    (SELECT axioma.scope_all_directions()) OR NOT EXISTS (
        SELECT 1 FROM jsonb_array_elements(payload::jsonb -> 'posting' -> 'entries') e,
             jsonb_array_elements(e -> 'lines') l
        WHERE l -> 'leg' -> 'hotSlots' ->> 'directionId' IS NOT NULL
          AND NOT ((l -> 'leg' -> 'hotSlots' ->> 'directionId') = ANY(axioma.visible_direction_ids()))
    )
);
DROP POLICY IF EXISTS journal_group_scope ON fin_journal_entry;
CREATE POLICY journal_group_scope ON fin_journal_entry AS RESTRICTIVE FOR SELECT TO axioma_app
USING (EXISTS (SELECT 1 FROM fin_posting_group g WHERE g.org_id=fin_journal_entry.org_id AND g.id=fin_journal_entry.posting_group_id));
DROP POLICY IF EXISTS journal_entry_scope ON fin_journal_line;
CREATE POLICY journal_entry_scope ON fin_journal_line AS RESTRICTIVE FOR SELECT TO axioma_app
USING (EXISTS (SELECT 1 FROM fin_journal_entry h WHERE h.org_id=fin_journal_line.org_id AND h.id=fin_journal_line.entry_id));
DROP POLICY IF EXISTS journal_entry_scope ON fin_journal_corr_pair;
CREATE POLICY journal_entry_scope ON fin_journal_corr_pair AS RESTRICTIVE FOR SELECT TO axioma_app
USING (EXISTS (SELECT 1 FROM fin_journal_entry h WHERE h.org_id=fin_journal_corr_pair.org_id AND h.id=fin_journal_corr_pair.entry_id));
DROP POLICY IF EXISTS journal_entry_scope ON fin_entry_seal;
CREATE POLICY journal_entry_scope ON fin_entry_seal AS RESTRICTIVE FOR SELECT TO axioma_app
USING (EXISTS (SELECT 1 FROM fin_journal_entry h WHERE h.org_id=fin_entry_seal.org_id AND h.id=fin_entry_seal.entry_id));
DROP POLICY IF EXISTS journal_entry_scope ON fin_group_anchor;
CREATE POLICY journal_entry_scope ON fin_group_anchor AS RESTRICTIVE FOR SELECT TO axioma_app
USING (EXISTS (SELECT 1 FROM fin_journal_entry h WHERE h.org_id=fin_group_anchor.org_id AND h.id=fin_group_anchor.entry_id));
DROP POLICY IF EXISTS journal_entry_scope ON rpt_rollup_account_day;
CREATE POLICY journal_entry_scope ON rpt_rollup_account_day AS RESTRICTIVE FOR SELECT TO axioma_app
USING (EXISTS (SELECT 1 FROM fin_journal_entry h WHERE h.org_id=rpt_rollup_account_day.org_id AND h.id=rpt_rollup_account_day.entry_id));
DROP POLICY IF EXISTS journal_entry_scope ON rpt_rollup_analytic_month;
CREATE POLICY journal_entry_scope ON rpt_rollup_analytic_month AS RESTRICTIVE FOR SELECT TO axioma_app
USING (EXISTS (SELECT 1 FROM fin_journal_entry h WHERE h.org_id=rpt_rollup_analytic_month.org_id AND h.id=rpt_rollup_analytic_month.entry_id));
DROP POLICY IF EXISTS journal_entry_scope ON rpt_rollup_corr_month;
CREATE POLICY journal_entry_scope ON rpt_rollup_corr_month AS RESTRICTIVE FOR SELECT TO axioma_app
USING (EXISTS (SELECT 1 FROM fin_journal_entry h WHERE h.org_id=rpt_rollup_corr_month.org_id AND h.id=rpt_rollup_corr_month.entry_id));

CREATE OR REPLACE FUNCTION axioma.journal_publish_rollups() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,public,pg_temp AS $$
BEGIN
INSERT INTO rpt_bucket_delta(org_id,id,source_id,entry_id,book_code,period_id,account_version_id,currency,
 turnover_dr,turnover_cr,stripe,committed_seq,is_sensitive_entry,direction_id)
SELECT e.org_id,l.id,l.id,e.id,e.book_code,e.occurred_on,l.account_version_id,e.functional_currency,
 CASE WHEN l.side='debit' THEN l.base_amount_minor ELSE 0 END,
 CASE WHEN l.side='credit' THEN l.base_amount_minor ELSE 0 END,
 e.sequence % 16,e.sequence,e.is_sensitive_entry,e.direction_id
FROM fin_journal_entry e JOIN fin_journal_line l ON l.org_id=e.org_id AND l.entry_id=e.id
WHERE e.org_id=NEW.org_id AND e.id=NEW.entry_id;
INSERT INTO rpt_rollup_account_day(org_id,entry_id,book_code,period_id,account_version_id,slice_key,currency,turnover_dr,turnover_cr,committed_seq,snapshot_xmin,is_sensitive_entry,direction_id,stripe)
SELECT e.org_id,e.id,e.book_code,e.occurred_on,l.account_version_id,'',e.functional_currency,
 CAST(sum(CASE WHEN l.side='debit' THEN l.base_amount_minor ELSE 0 END) AS BIGINT),CAST(sum(CASE WHEN l.side='credit' THEN l.base_amount_minor ELSE 0 END) AS BIGINT),e.sequence,pg_snapshot_xmin(pg_current_snapshot()),e.is_sensitive_entry,e.direction_id,e.sequence % 16
FROM fin_journal_entry e JOIN fin_journal_line l ON l.org_id=e.org_id AND l.entry_id=e.id
 WHERE e.org_id=NEW.org_id AND e.id=NEW.entry_id GROUP BY e.org_id,e.id,l.account_version_id;
INSERT INTO rpt_rollup_analytic_month(org_id,entry_id,book_code,period_id,account_version_id,analytic_slice_blake3,currency,turnover_dr,turnover_cr,committed_seq,snapshot_xmin,is_sensitive_entry,direction_id,stripe)
SELECT e.org_id,e.id,e.book_code,e.posting_period,l.account_version_id,l.analytic_slice_blake3,e.functional_currency,
 CAST(sum(CASE WHEN l.side='debit' THEN l.base_amount_minor ELSE 0 END) AS BIGINT),CAST(sum(CASE WHEN l.side='credit' THEN l.base_amount_minor ELSE 0 END) AS BIGINT),e.sequence,pg_snapshot_xmin(pg_current_snapshot()),e.is_sensitive_entry,e.direction_id,e.sequence % 16
FROM fin_journal_entry e JOIN fin_journal_line l ON l.org_id=e.org_id AND l.entry_id=e.id
 WHERE e.org_id=NEW.org_id AND e.id=NEW.entry_id GROUP BY e.org_id,e.id,l.account_version_id,l.analytic_slice_blake3;
INSERT INTO rpt_rollup_corr_month(org_id,entry_id,book_code,period_id,account_version_id,credit_account_ver_id,currency,turnover_dr,turnover_cr,committed_seq,snapshot_xmin,is_sensitive_entry,direction_id,stripe)
SELECT e.org_id,e.id,e.book_code,e.posting_period,l.debit_account_ver_id,l.credit_account_ver_id,e.functional_currency,
 CAST(sum(l.base_amount_minor) AS BIGINT),0,e.sequence,pg_snapshot_xmin(pg_current_snapshot()),e.is_sensitive_entry,e.direction_id,e.sequence % 16
FROM fin_journal_entry e JOIN fin_journal_corr_pair l ON l.org_id=e.org_id AND l.entry_id=e.id
 WHERE e.org_id=NEW.org_id AND e.id=NEW.entry_id GROUP BY e.org_id,e.id,l.debit_account_ver_id,l.credit_account_ver_id;

RETURN NEW;
END $$;
ALTER FUNCTION axioma.journal_publish_rollups() OWNER TO axioma_ledger_guard;
REVOKE ALL ON FUNCTION axioma.journal_publish_rollups() FROM PUBLIC;
REVOKE INSERT ON rpt_rollup_account_day,rpt_rollup_analytic_month,rpt_rollup_corr_month FROM axioma_app;
GRANT INSERT ON rpt_rollup_account_day,rpt_rollup_analytic_month,rpt_rollup_corr_month TO axioma_ledger_guard;
DROP TRIGGER IF EXISTS journal_publish_rollups ON fin_entry_seal;
CREATE TRIGGER journal_publish_rollups AFTER INSERT ON fin_entry_seal FOR EACH ROW EXECUTE FUNCTION axioma.journal_publish_rollups();

CREATE OR REPLACE VIEW journal_schema_version AS SELECT 1 AS version;
GRANT SELECT ON journal_schema_version TO axioma_app,axioma_ledger_guard;

REVOKE INSERT ON rpt_bucket_delta,rpt_turnover_bucket FROM axioma_app;
GRANT INSERT ON rpt_bucket_delta,rpt_turnover_bucket TO axioma_ledger_guard;
DROP POLICY IF EXISTS journal_entry_scope ON rpt_bucket_delta;
CREATE POLICY journal_entry_scope ON rpt_bucket_delta AS RESTRICTIVE FOR SELECT TO axioma_app
USING (EXISTS (SELECT 1 FROM fin_journal_entry e WHERE e.org_id=rpt_bucket_delta.org_id AND e.id=rpt_bucket_delta.entry_id));
DROP POLICY IF EXISTS journal_entry_scope ON rpt_turnover_bucket;
CREATE POLICY journal_entry_scope ON rpt_turnover_bucket AS RESTRICTIVE FOR SELECT TO axioma_app
USING (EXISTS (SELECT 1 FROM fin_journal_entry e WHERE e.org_id=rpt_turnover_bucket.org_id AND e.id=rpt_turnover_bucket.entry_id));
CREATE OR REPLACE FUNCTION axioma.compact_turnover() RETURNS void
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,public,pg_temp AS $$
BEGIN
 IF axioma.current_actor_id() IS DISTINCT FROM 'sys:rollup' THEN
   RAISE EXCEPTION 'rollup worker required' USING ERRCODE='42501';
 END IF;
 PERFORM axioma.assert_write_admission(axioma.current_org_id());
 PERFORM pg_advisory_xact_lock(hashtextextended('rpt_rollup:' || axioma.current_org_id(),0));
WITH pending AS MATERIALIZED (
 SELECT d.entry_id,d.account_version_id
 FROM rpt_bucket_delta d
 WHERE d.org_id=(SELECT axioma.current_org_id()) AND NOT EXISTS (
   SELECT 1 FROM rpt_turnover_bucket b WHERE b.org_id=d.org_id AND b.entry_id=d.entry_id
   AND b.account_version_id=d.account_version_id)
 GROUP BY d.entry_id,d.account_version_id ORDER BY d.entry_id,d.account_version_id LIMIT 256
)
INSERT INTO rpt_turnover_bucket(org_id,entry_id,account_version_id,book_code,period_id,currency,
 turnover_dr,turnover_cr,committed_seq,stripe,is_sensitive_entry,direction_id)
SELECT d.org_id,d.entry_id,d.account_version_id,d.book_code,d.period_id,d.currency,
 sum(d.turnover_dr),sum(d.turnover_cr),d.committed_seq,d.stripe,d.is_sensitive_entry,d.direction_id
FROM rpt_bucket_delta d JOIN pending USING(entry_id,account_version_id)
WHERE d.org_id=(SELECT axioma.current_org_id())
GROUP BY d.org_id,d.entry_id,d.account_version_id,d.book_code,d.period_id,d.currency,
 d.committed_seq,d.stripe,d.is_sensitive_entry,d.direction_id
ORDER BY d.entry_id,d.account_version_id ON CONFLICT DO NOTHING;
END $$;
ALTER FUNCTION axioma.compact_turnover() OWNER TO axioma_ledger_guard;
REVOKE ALL ON FUNCTION axioma.compact_turnover() FROM PUBLIC;
GRANT EXECUTE ON FUNCTION axioma.compact_turnover() TO axioma_app;

CREATE OR REPLACE FUNCTION axioma.turnover_contour(p_book text,p_currency text,p_start text,p_end text,p_seq bigint)
RETURNS TABLE(partial_scope boolean,sealed_minor bigint)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path=pg_catalog,public,pg_temp AS $$
WITH entries AS (
 SELECT e.id,CASE WHEN (g.is_sensitive_entry AND NOT (SELECT axioma.can_read_sensitive())) OR
      (NOT (SELECT axioma.scope_all_directions()) AND EXISTS (
       SELECT 1 FROM jsonb_array_elements(g.payload::jsonb->'posting'->'entries') je,
       jsonb_array_elements(je->'lines') jl
       WHERE jl->'leg'->'hotSlots'->>'directionId' IS NOT NULL AND NOT
        ((jl->'leg'->'hotSlots'->>'directionId')=ANY(axioma.visible_direction_ids())))) THEN 1 ELSE 0 END AS hidden,
 CASE WHEN min(l.party_id)=max(l.party_id) AND count(p.id)=count(*)
      THEN min(l.party_id) END AS contributor,
 sum(CASE WHEN l.side='debit' THEN l.base_amount_minor ELSE 0 END) AS dr,
 sum(CASE WHEN l.side='credit' THEN l.base_amount_minor ELSE 0 END) AS cr
 FROM fin_journal_entry e JOIN fin_entry_seal s ON s.org_id=e.org_id AND s.entry_id=e.id
 JOIN fin_posting_group g ON g.org_id=e.org_id AND g.id=e.posting_group_id
 JOIN fin_journal_line l ON l.org_id=e.org_id AND l.entry_id=e.id
 LEFT JOIN party_party p ON p.org_id=l.org_id AND p.id=l.party_id
 WHERE e.org_id=(SELECT axioma.current_org_id()) AND e.book_code=p_book AND e.functional_currency=p_currency
   AND e.occurred_on BETWEEN p_start AND p_end AND e.sequence<=p_seq
 GROUP BY e.id,g.id,g.org_id,g.is_sensitive_entry,g.payload
), cohort AS (
 SELECT contributor,max(hidden) AS hidden,sum(dr) AS dr,sum(cr) AS cr FROM entries WHERE hidden=1 GROUP BY contributor
)
SELECT coalesce(max(hidden),0)>0,
 CASE WHEN count(*)=count(contributor) AND count(CASE WHEN dr<>0 THEN 1 END)>=3
 AND min(CASE WHEN dr=cr THEN 1 ELSE 0 END)=1
 AND max(abs(dr))<=sum(abs(dr))/2 THEN CAST(sum(dr) AS BIGINT) END
FROM cohort
$$;
ALTER FUNCTION axioma.turnover_contour(text,text,text,text,bigint) OWNER TO axioma_ledger_guard;
REVOKE ALL ON FUNCTION axioma.turnover_contour(text,text,text,text,bigint) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION axioma.turnover_contour(text,text,text,text,bigint) TO axioma_app;
