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
INSERT INTO rpt_rollup_account_day(org_id,entry_id,book_code,period_id,account_version_id,slice_key,currency,turnover_dr,turnover_cr,committed_seq,snapshot_xmin,is_sensitive_entry,direction_id)
SELECT e.org_id,e.id,e.book_code,e.occurred_on,l.account_version_id,'',e.functional_currency,
 CAST(sum(CASE WHEN l.side='debit' THEN l.base_amount_minor ELSE 0 END) AS BIGINT),CAST(sum(CASE WHEN l.side='credit' THEN l.base_amount_minor ELSE 0 END) AS BIGINT),e.sequence,pg_snapshot_xmin(pg_current_snapshot()),e.is_sensitive_entry,e.direction_id
FROM fin_journal_entry e JOIN fin_journal_line l ON l.org_id=e.org_id AND l.entry_id=e.id
 WHERE e.org_id=NEW.org_id AND e.id=NEW.entry_id GROUP BY e.org_id,e.id,l.account_version_id;
INSERT INTO rpt_rollup_analytic_month(org_id,entry_id,book_code,period_id,account_version_id,analytic_slice_blake3,currency,turnover_dr,turnover_cr,committed_seq,snapshot_xmin,is_sensitive_entry,direction_id)
SELECT e.org_id,e.id,e.book_code,e.posting_period,l.account_version_id,l.analytic_slice_blake3,e.functional_currency,
 CAST(sum(CASE WHEN l.side='debit' THEN l.base_amount_minor ELSE 0 END) AS BIGINT),CAST(sum(CASE WHEN l.side='credit' THEN l.base_amount_minor ELSE 0 END) AS BIGINT),e.sequence,pg_snapshot_xmin(pg_current_snapshot()),e.is_sensitive_entry,e.direction_id
FROM fin_journal_entry e JOIN fin_journal_line l ON l.org_id=e.org_id AND l.entry_id=e.id
 WHERE e.org_id=NEW.org_id AND e.id=NEW.entry_id GROUP BY e.org_id,e.id,l.account_version_id,l.analytic_slice_blake3;
INSERT INTO rpt_rollup_corr_month(org_id,entry_id,book_code,period_id,account_version_id,credit_account_ver_id,currency,turnover_dr,turnover_cr,committed_seq,snapshot_xmin,is_sensitive_entry,direction_id)
SELECT e.org_id,e.id,e.book_code,e.posting_period,l.debit_account_ver_id,l.credit_account_ver_id,e.functional_currency,
 CAST(sum(l.base_amount_minor) AS BIGINT),0,e.sequence,pg_snapshot_xmin(pg_current_snapshot()),e.is_sensitive_entry,e.direction_id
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
