SELECT id FROM cst_record WHERE org_id=$1 AND id=$2 AND entity_key=$3 AND is_sandbox=$4 FOR KEY SHARE;
