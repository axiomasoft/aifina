INSERT INTO bnk_statement_import(org_id,id,account_id,source_sha256,period_start,period_end)
SELECT org_id,'bnk_01J00000000000000000000009',account_id,lower(hex(zeroblob(32))),'2026-07-01','2026-07-31'
FROM bnk_statement_tx WHERE dedup_slot_key='capture';

WITH cash(id,day,value,credit,provider,ordinal,slot) AS (VALUES
 ('bnk_01J00000000000000000000005','2026-04-10',1,0,'ref_01JEF902A2B3C4D5E6F7G8H9J2',1,'refund'),
 ('bnk_01J00000000000000000000006','2026-04-03',122,1,'pay_01JEF901A2B3C4D5E6F7G8H9J1',2,'card'),
 ('bnk_01J00000000000000000000007','2026-04-10',122,0,'ref_01JEF902A2B3C4D5E6F7G8H9J3',3,'sbp'),
 ('bnk_01J00000000000000000000008','2026-04-12',25620000000,1,'pay_01JEF901A2B3C4D5E6F7G8H9J2',4,'later'),
 ('bnk_01J00000000000000000000010','2026-07-01',122,1,'pay_01JEF901A2B3C4D5E6F7G8H9J3',5,'july')
)
INSERT INTO bnk_statement_tx(org_id,id,account_id,import_id,booking_date,amount_minor,currency_code,is_credit,
 provider_tx_id,provider_tx_id_mutable,econ_fp_sha256,occurrence_seq,dedup_slot_key,status,counterparty_name,counterparty_inn,purpose)
SELECT b.org_id,c.id,b.account_id,i.id,c.day,c.value,b.currency_code,c.credit,c.provider,0,
 b.econ_fp_sha256,c.ordinal,c.slot,'POSTED_SETTLED','','','Settlement'
FROM bnk_statement_tx b CROSS JOIN cash c JOIN bnk_statement_import i
  ON i.org_id=b.org_id AND i.account_id=b.account_id AND c.day BETWEEN i.period_start AND i.period_end
WHERE b.dedup_slot_key='capture';

INSERT INTO fin_period_lock(org_id,book_code,period_id,lock_status,lock_epoch,updated_by,updated_at)
SELECT org_id,book_code,'2026-07','OPEN',1,updated_by,updated_at FROM fin_period_lock
WHERE book_code='RSBU' AND period_id='2026-04';
INSERT INTO tax_period_lock(id,org_id,filing_unit_id,reporting_period,period_start,period_end,lock_status,pack_sha256,rule_snapshot_hash)
SELECT 'tax_01J00000000000000000000009',org_id,filing_unit_id,'2026-Q3','2026-07-01','2026-09-30','OPEN',pack_sha256,rule_snapshot_hash
FROM tax_period_lock WHERE reporting_period='2026-Q2';
INSERT INTO tax_threshold_state(id,org_id,filing_unit_id,jurisdiction_id,rule_id,window_key,gross_amount_minor,tx_count,threshold_minor,status,updated_at_ms)
SELECT 'tax_01J00000000000000000000010',org_id,filing_unit_id,jurisdiction_id,rule_id,'2026-Q3',0,0,threshold_minor,'BELOW',updated_at_ms
FROM tax_threshold_state WHERE window_key='2026-Q2';
