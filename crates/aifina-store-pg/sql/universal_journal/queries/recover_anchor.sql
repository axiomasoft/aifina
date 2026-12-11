INSERT INTO fin_group_anchor(org_id,entry_id,posting_group_id) SELECT org_id,entry_id,id FROM fin_posting_group WHERE org_id=$1 AND id=$2;
