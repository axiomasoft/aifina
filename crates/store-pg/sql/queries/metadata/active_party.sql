SELECT kind FROM party_party WHERE org_id=$1 AND id=$2 AND is_active FOR SHARE;
