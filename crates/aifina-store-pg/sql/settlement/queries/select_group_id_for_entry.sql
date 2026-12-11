SELECT posting_group_id
FROM public.fin_journal_entry
WHERE org_id = $1 AND id = $2;
