INSERT INTO tax_regime(id,org_id,code,created_at,name_i18n,payer_kinds,compatible_with,pack_install_id,jurisdiction_id,name,tax_family,accounting_basis,deduction_mode,filing_cadence,valid_from,recorded_at_ms,config_json)
SELECT 'tax_00000000000000000000000004',org_id,'annual',1,'{}','[]','[]',id,jurisdiction_id,'annual','INDIRECT_VAT_GST','ACCRUAL','FULL_CREDIT','QUARTERLY','2025-01-01',1,'{}'
FROM tax_pack_install WHERE pack_code='base';
INSERT INTO tax_filing_unit(id,tenant_id,org_id,jurisdiction_id,regime_id,reporting_currency,reporting_exponent,coa_profile_ref,effective_from,recorded_at_ms)
SELECT 'tax_00000000000000000000000005',tenant_id,org_id,jurisdiction_id,'tax_00000000000000000000000004','RUB',2,'chart','2025-01-01',1 FROM tax_pack_install WHERE pack_code='base';
WITH reports(id,form,input) AS (VALUES
 ('tax_00000000000000000000000006','ANNUAL','{"income":{"minor":"100000","currency":"RUB"},"ownNet":{"minor":"80000","currency":"RUB"}}'),
 ('tax_00000000000000000000000007','1151111','{"section3AverageWage":{"minor":"WAGE","currency":"RUB"}}'))
INSERT INTO tax_return_snapshot(id,org_id,filing_unit_id,form_code,reporting_period,status,cel_critical_refusal_count,pack_id,pack_sha256,rule_snapshot_hash,regional_overlays_jcs,engine_version,xsd_sha256,cel_rules_sha256,knowledge_cutoff_at,input_snapshot_jcs,input_snapshot_sha256,exported_stale_pack)
SELECT reports.id,org_id,'tax_00000000000000000000000005',form,'2025-Y','FILED_LOCKED',0,p.id,content_sha256,content_sha256,'[]','1',content_sha256,content_sha256,1,input,content_sha256,0
FROM reports CROSS JOIN tax_pack_install p WHERE p.pack_code='base';
INSERT INTO ru_tax_submission_outbox(id,org_id,snapshot_id,fns_authority_code,form_knd,artifact_sha256,created_at_ms)
SELECT 'ext_00000000000000000000000008',org_id,id,'3000',form_code,input_snapshot_sha256,1 FROM tax_return_snapshot WHERE form_code='1151111';
INSERT INTO ru_tks_docflow(id,org_id,submission_id,operator_name,operator_docflow_id,state,updated_at_ms)
SELECT 'ext_00000000000000000000000009',org_id,id,'operator','flow','ACCEPTED',1 FROM ru_tax_submission_outbox;
INSERT INTO fin_statutory_policy_version(org_id,id,valid_from,recorded_at,policy_jcs)
SELECT org_id,'pol_00000000000000000000000001','2026-01-01',1,'{"catering":{"annualSnapshotId":"tax_00000000000000000000000006","filedRsvId":"tax_00000000000000000000000007","region":"RU-30","registers":{"001":{"fnNumber":"002"}},"timeZone":"UTC","switchVatRate":"5"}}' FROM tax_pack_install WHERE pack_code='base';
WITH codes(code) AS (VALUES ('50.02'),('57.03'),('90.01.1'),('10.01'),('91.01'),('20.01'),('94')),
 books(book) AS (VALUES ('RSBU'),('MGMT'))
INSERT INTO fin_account(org_id,id,created_at,code,book_scope,kind,currency,opened_on)
SELECT org_id,'acc_'||printf('%026d',row_number() OVER (ORDER BY book,code)),1,code,book,'active_passive','RUB','2025-01-01'
FROM books,codes,tax_filing_unit;
INSERT INTO fin_account_version(org_id,id,created_at,account_id,code,account_class,account_kind,is_postable,name_i18n,parent_path,valid_from,recorded_at,is_tax_tracked_nu)
SELECT org_id,'acv_'||substr(id,5),1,id,code,'balance',kind,1,'{}','/','2025-01-01',1,book_scope='RSBU' FROM fin_account WHERE opened_on='2025-01-01';
INSERT INTO cst_record(org_id,id,entity_key,data_json,created_at,updated_at,is_sandbox)
SELECT org_id,'cst_00000000000000000000000001','warehouse','{}',1,1,0 FROM tax_filing_unit
UNION ALL SELECT org_id,'cst_00000000000000000000000002','item','{}',1,1,0 FROM tax_filing_unit;
