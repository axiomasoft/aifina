-- @ev
SELECT filing_unit_id FROM tax_event WHERE org_id=$1 AND tenant_id=$2 AND id=$3 LIMIT 1
-- @old
SELECT u.jurisdiction_id,u.superseded_by_id,u.effective_from,CAST(r.config_json AS TEXT) AS config FROM tax_filing_unit u JOIN tax_regime r ON r.org_id=u.org_id AND r.id=u.regime_id WHERE u.org_id=$1 AND u.tenant_id=$2 AND u.id=$3
-- @rule
SELECT id FROM tax_rule WHERE org_id=$1 AND pack_install_id=$2 AND rule_code=$3 AND superseded_at IS NULL ORDER BY CASE WHEN valid_from<=$4 AND (valid_to IS NULL OR valid_to>$4) THEN 0 ELSE 1 END,valid_from DESC LIMIT 1
-- @reg
INSERT INTO tax_regime (id,org_id,created_at,code,name_i18n,payer_kinds,compatible_with,pack_install_id,jurisdiction_id,name,tax_family,accounting_basis,deduction_mode,filing_cadence,valid_from,recorded_at_ms,config_json) VALUES ($1,$2,$13,$3,'{}','[]','[]',$4,$5,$6,$7,$8,$9,$10,$11,$13,json(CAST($12 AS TEXT)))
-- @unit
INSERT INTO tax_filing_unit (id,tenant_id,org_id,jurisdiction_id,regime_id,reporting_currency,reporting_exponent,coa_profile_ref,effective_from,recorded_at_ms,parent_filing_unit_id) SELECT $1,tenant_id,org_id,jurisdiction_id,$2,reporting_currency,reporting_exponent,coa_profile_ref,$3,$7,parent_filing_unit_id FROM tax_filing_unit WHERE org_id=$4 AND tenant_id=$5 AND id=$6
-- @close
UPDATE tax_filing_unit SET effective_to=$3,superseded_by_id=$4,superseded_at_ms=$5 WHERE org_id=$1 AND id=$2
-- @locks
SELECT reporting_period,CAST(period_start AS TEXT) AS ps,CAST(period_end AS TEXT) AS pe FROM tax_period_lock WHERE org_id=$1 AND filing_unit_id=$2 AND period_end>=$3 AND lock_status='OPEN' ORDER BY period_start
-- @ilk
INSERT INTO tax_period_lock (id,org_id,filing_unit_id,reporting_period,period_start,period_end,lock_status,pack_sha256,rule_snapshot_hash) VALUES ($1,$2,$3,$4,$5,$6,'OPEN',$7,$8)
-- @ist
INSERT INTO tax_threshold_state (id,org_id,filing_unit_id,jurisdiction_id,rule_id,window_key,status,gross_amount_minor,tx_count,threshold_minor,updated_at_ms) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,0,$9,$10)
-- @osel
SELECT payload_jcs FROM sys_outbox WHERE org_id=$1 AND topic=$2
-- @oins
INSERT INTO sys_outbox(event_id,org_id,topic,payload_jcs,status,occurred_at_ms,created_at_ms) VALUES($1,$2,$3,$4,'PENDING',$5,$5)
-- @dlk
SELECT id FROM tax_period_lock WHERE org_id=$1 AND filing_unit_id=$2 AND period_start<=$3 AND period_end>=$3 LIMIT 1
-- @pex
SELECT id FROM tax_amendment_proposal WHERE org_id=$1 AND event_id=$2 AND proposed_snapshot_hash=$3 LIMIT 1
-- @pin
INSERT INTO tax_amendment_proposal (id,org_id,event_id,period_lock_id,pack_sha256,rule_snapshot_hash,proposed_snapshot_hash,recorded_at_ms) VALUES ($1,$2,$3,$4,$5,$6,$7,$8)
-- @hd
SELECT CAST(COALESCE(SUM(income_gr4_minor),0) AS TEXT) AS delta FROM ru_usn_kudir_entry WHERE org_id=$1 AND vat_mode IS NOT NULL AND operation_date>=$2 AND operation_date<=$3 AND tax_year=$4
