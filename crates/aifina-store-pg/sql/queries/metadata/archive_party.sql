UPDATE party_party SET is_active=FALSE WHERE org_id=$1 AND id=$2 AND is_active;
