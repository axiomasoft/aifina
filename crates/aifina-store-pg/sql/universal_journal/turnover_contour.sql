-- The generated baseline installs the original function. Replace it in the
-- same migration transaction before granting access to the upgraded store.
CREATE INDEX IF NOT EXISTS rpt_delta_period_idx ON rpt_bucket_delta(org_id,book_code,currency,period_id);
CREATE INDEX IF NOT EXISTS fin_entry_contour_idx ON fin_journal_entry(org_id,book_code,functional_currency,occurred_on);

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
 g.is_sensitive_entry AS sensitive,
 ARRAY(SELECT DISTINCT jl->'leg'->'hotSlots'->>'directionId' AS dir
       FROM jsonb_array_elements(g.payload::jsonb->'posting'->'entries') je,
            jsonb_array_elements(je->'lines') jl
       WHERE jl->'leg'->'hotSlots'->>'directionId' IS NOT NULL ORDER BY dir) AS directions,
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
), hidden_subjects AS (
 -- Scopes can differ by one exact set of directions, including a direction
 -- carried only on the opposite leg. Check each such difference independently.
 SELECT sensitive,directions,contributor,sum(dr) AS dr
 FROM entries WHERE hidden=1 GROUP BY sensitive,directions,contributor
), unsafe_slice AS (
 SELECT 1 FROM hidden_subjects GROUP BY sensitive,directions
 HAVING count(CASE WHEN dr<>0 THEN 1 END)<3 OR max(abs(dr))>sum(abs(dr))/2
), cohort AS (
 SELECT contributor,max(hidden) AS hidden,sum(dr) AS dr,sum(cr) AS cr FROM entries WHERE hidden=1 GROUP BY contributor
)
SELECT coalesce(max(hidden),0)>0,
 CASE WHEN NOT EXISTS (SELECT 1 FROM unsafe_slice) AND count(*)=count(contributor) AND count(CASE WHEN dr<>0 THEN 1 END)>=3
 AND min(CASE WHEN dr=cr THEN 1 ELSE 0 END)=1
 AND max(abs(dr))<=sum(abs(dr))/2 THEN CAST(sum(dr) AS BIGINT) END
FROM cohort
$$;
ALTER FUNCTION axioma.turnover_contour(text,text,text,text,bigint) OWNER TO axioma_ledger_guard;
REVOKE ALL ON FUNCTION axioma.turnover_contour(text,text,text,text,bigint) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION axioma.turnover_contour(text,text,text,text,bigint) TO axioma_app;
