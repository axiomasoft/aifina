WITH movements(id,day,amount,incoming,provider,slot,sequence) AS (VALUES
 ('bnk_01J00000000000000000000005','2026-04-10',1,FALSE,'ref_01JEF902A2B3C4D5E6F7G8H9J2','refund',1),
 ('bnk_01J00000000000000000000006','2026-04-03',122,TRUE,'pay_01JEF901A2B3C4D5E6F7G8H9J1','card',2),
 ('bnk_01J00000000000000000000007','2026-04-02',999999999999999,TRUE,'pay_01JEF901A2B3C4D5E6F7G8H9J9','maximum',3),
 ('bnk_01J00000000000000000000010','2026-04-02',7320000,TRUE,'pay_01JEF901A2B3C4D5E6F7G8H9JB','ordinary',4))
INSERT INTO bnk_statement_tx(org_id,id,account_id,import_id,booking_date,amount_minor,currency_code,is_credit,
 provider_tx_id,provider_tx_id_mutable,econ_fp_sha256,occurrence_seq,dedup_slot_key,status,counterparty_name,counterparty_inn,purpose)
SELECT b.org_id,m.id,b.account_id,b.import_id,m.day,m.amount,'RUB',m.incoming,m.provider,FALSE,b.econ_fp_sha256,m.sequence,m.slot,'POSTED_SETTLED','','','Settlement'
FROM bnk_statement_tx b CROSS JOIN movements m WHERE b.dedup_slot_key='capture';
