INSERT INTO resto_catering_149_status(id,org_id,tenant_id,tax_year,source_year,region,
  annual_totals_ref,filed_rsv_ref,income_minor,own_net_minor,rsv_wage_minor,base_digest,
  region_digest,decision,valid_through,forecast_date,switch_date)
VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,NULLIF($15,''),NULLIF($16,''),NULLIF($17,''))
ON CONFLICT(org_id,tax_year) DO UPDATE SET
  forecast_date=COALESCE(resto_catering_149_status.forecast_date,excluded.forecast_date),
  switch_date=COALESCE(resto_catering_149_status.switch_date,excluded.switch_date)
WHERE resto_catering_149_status.tenant_id=excluded.tenant_id AND
  resto_catering_149_status.decision=excluded.decision AND
  resto_catering_149_status.base_digest=excluded.base_digest AND
  resto_catering_149_status.region_digest=excluded.region_digest AND
  resto_catering_149_status.annual_totals_ref=excluded.annual_totals_ref AND
  resto_catering_149_status.filed_rsv_ref=excluded.filed_rsv_ref
RETURNING id
