WITH cash(id,day,value,credit,provider,ordinal,slot) AS (VALUES
 ('bnk_01J00000000000000000000005','2026-04-10',1,0,'ref_01JEF902A2B3C4D5E6F7G8H9J2',1,'refund'),
 ('bnk_01J00000000000000000000006','2026-04-03',122,1,'pay_01JEF901A2B3C4D5E6F7G8H9J1',2,'card'),
 ('bnk_01J00000000000000000000007','2026-04-10',122,0,'ref_01JEF902A2B3C4D5E6F7G8H9J3',3,'sbp'),
 ('bnk_01J00000000000000000000008','2026-04-12',25620000000,1,'pay_01JEF901A2B3C4D5E6F7G8H9J2',4,'later')
)
INSERT INTO bnk_statement_tx(org_id,id,account_id,import_id,booking_date,amount_minor,currency_code,is_credit,
 provider_tx_id,provider_tx_id_mutable,econ_fp_sha256,occurrence_seq,dedup_slot_key,status,counterparty_name,counterparty_inn,purpose)
SELECT b.org_id,c.id,b.account_id,i.id,c.day,c.value,b.currency_code,c.credit,c.provider,0,
 b.econ_fp_sha256,c.ordinal,c.slot,'POSTED_SETTLED','','','Settlement'
FROM bnk_statement_tx b CROSS JOIN cash c JOIN bnk_statement_import i
  ON i.org_id=b.org_id AND i.account_id=b.account_id AND c.day BETWEEN i.period_start AND i.period_end
WHERE b.dedup_slot_key='capture';
