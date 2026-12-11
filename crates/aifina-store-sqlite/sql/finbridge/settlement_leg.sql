INSERT INTO fin_settlement_leg(id,org_id,batch_id,leg_no,open_item_id,leg_role,delta_amount_minor,
    delta_bu_base_minor,delta_nu_base_minor,delta_vat_minor,created_at)
SELECT $3,o.id,$4,$5,$6,$7,$8,$8,$8,$9,$10 FROM core_organization o
WHERE o.id=$2 AND (o.tenant_account_id=$1 OR (o.tenant_account_id IS NULL AND substr(o.id,5)=substr($1,5)))
