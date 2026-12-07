UPDATE journal_upgrade_groups SET legacy_payload=payload, payload=$3, recon_bridge_code=$4,
 source_document_id=$5, is_sensitive_entry=$6, direction_id=$7 WHERE org_id=$1 AND id=$2;
