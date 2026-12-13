-- Hidden = sensitive group or any out-of-scope stored line `direction_id` in the group (no posting JSON; see turnovers.sql).
WITH entries AS (
 SELECT e.id,CASE WHEN (g.is_sensitive_entry AND NOT ?7) OR
      (?8<>'*' AND EXISTS (
       SELECT 1 FROM fin_journal_entry ge JOIN fin_journal_line gl ON gl.org_id=ge.org_id AND gl.entry_id=ge.id
       WHERE ge.org_id=g.org_id AND ge.posting_group_id=g.id AND gl.direction_id IS NOT NULL AND
       instr(','||?8||',',','||gl.direction_id||',')=0)) THEN 1 ELSE 0 END AS hidden,
 g.is_sensitive_entry AS sensitive,
 (SELECT group_concat(DISTINCT gl.direction_id ORDER BY gl.direction_id)
  FROM fin_journal_entry ge JOIN fin_journal_line gl ON gl.org_id=ge.org_id AND gl.entry_id=ge.id
  WHERE ge.org_id=g.org_id AND ge.posting_group_id=g.id) AS directions,
 CASE WHEN min(l.party_id)=max(l.party_id) AND count(p.id)=count(*)
      THEN min(l.party_id) END AS contributor,
 sum(CASE WHEN l.side='debit' THEN l.base_amount_minor ELSE 0 END) AS dr,
 sum(CASE WHEN l.side='credit' THEN l.base_amount_minor ELSE 0 END) AS cr
 FROM fin_journal_entry e JOIN fin_entry_seal s ON s.org_id=e.org_id AND s.entry_id=e.id
 JOIN fin_posting_group g ON g.org_id=e.org_id AND g.id=e.posting_group_id
 JOIN fin_journal_line l ON l.org_id=e.org_id AND l.entry_id=e.id
 LEFT JOIN party_party p ON p.org_id=l.org_id AND p.id=l.party_id
 WHERE e.org_id=?1 AND e.book_code=?2 AND e.functional_currency=?3
   AND e.occurred_on BETWEEN ?4 AND ?5 AND e.sequence<=?6
 GROUP BY e.id,g.id,g.org_id,g.is_sensitive_entry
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
