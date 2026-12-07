UPDATE doc_header SET status='POSTED',number=?3,posted_at=?4,posted_by=?5 WHERE org_id=?1 AND id=?2 AND status='DRAFT' AND draft_revision=?6;
