UPDATE journal_upgrade_lines SET analytic_slice_blake3=$3,recon_bridge_code=$4,is_sensitive_entry=$5 WHERE org_id=$1 AND id=$2;
