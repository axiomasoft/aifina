SELECT id FROM doc_header WHERE org_id=$1 AND id=$2 FOR KEY SHARE;
