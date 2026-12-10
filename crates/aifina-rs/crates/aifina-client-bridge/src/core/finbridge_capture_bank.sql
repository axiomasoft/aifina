INSERT INTO bnk_connection(id,org_id,provider_code,proxyma_secret_ref)
  VALUES('bnk_01J00000000000000000000001','{org}','bank','vault-key');
INSERT INTO bnk_account(id,org_id,connection_id,account_20,bik_9,currency_code)
  VALUES('bnk_01J00000000000000000000002','{org}','bnk_01J00000000000000000000001','12345678901234567890','123456789','RUB');
INSERT INTO bnk_statement_import(org_id,id,account_id,source_sha256,period_start,period_end)
  VALUES('{org}','bnk_01J00000000000000000000003','bnk_01J00000000000000000000002','{digest}','2026-04-01','2026-04-30');
INSERT INTO bnk_statement_tx(org_id,id,account_id,import_id,booking_date,amount_minor,currency_code,is_credit,
    provider_tx_id,provider_tx_id_mutable,econ_fp_sha256,occurrence_seq,dedup_slot_key,status,counterparty_name,counterparty_inn,purpose)
  VALUES('{org}','bnk_01J00000000000000000000004','bnk_01J00000000000000000000002','bnk_01J00000000000000000000003',
    '2026-04-02',{gross},'RUB',TRUE,'pay_01JEF901A2B3C4D5E6F7G8H9J0',FALSE,'{digest}',0,'capture','POSTED_SETTLED','Buyer','','Advance');
