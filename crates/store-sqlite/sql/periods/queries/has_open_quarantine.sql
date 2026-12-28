SELECT EXISTS(SELECT 1 FROM doc_draft_entry WHERE org_id=?1 AND bec_quarantine_flag=1 AND status<>'POSTED')
