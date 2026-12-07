SELECT EXISTS(SELECT 1 FROM fin_posting_group g JOIN fin_journal_line l ON l.org_id=g.org_id
 AND (l.entry_id=g.entry_id OR l.entry_id IN (SELECT jsonb_array_elements_text(g.payload::jsonb->'entryIds')))
 LEFT JOIN ref_article a ON a.org_id=l.org_id AND a.id=l.article_id
 WHERE g.org_id=$1 AND g.id=$2 AND (l.is_sensitive_entry OR a.is_sensitive));
