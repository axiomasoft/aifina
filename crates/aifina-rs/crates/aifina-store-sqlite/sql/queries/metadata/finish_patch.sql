UPDATE doc_header SET draft_revision=draft_revision+1,total_minor=?4,total_tax_minor=?5 WHERE org_id=?1 AND id=?2 AND draft_revision=?3 AND status='DRAFT';
