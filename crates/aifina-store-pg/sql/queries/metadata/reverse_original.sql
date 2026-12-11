UPDATE doc_header SET status='REVERSED' WHERE org_id=$1 AND id=$2 AND status='POSTED';
