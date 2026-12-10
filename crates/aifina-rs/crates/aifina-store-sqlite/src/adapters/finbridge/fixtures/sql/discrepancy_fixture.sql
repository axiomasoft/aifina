INSERT INTO bnk_statement_tx(org_id,id,account_id,import_id,booking_date,amount_minor,currency_code,is_credit,
    provider_tx_id,provider_tx_id_mutable,econ_fp_sha256,occurrence_seq,dedup_slot_key,status,
    counterparty_name,counterparty_inn,purpose,journal_entry_id)
SELECT j.org_id,?1,'bnk_01J00000000000000000000002','bnk_01J00000000000000000000003',?2,?7,'RUB',?3,
    ?4,FALSE,?5,0,?4,'POSTED_SETTLED','Buyer','','Settlement',j.id
FROM fin_journal_entry j WHERE j.id=?6 AND j.book_code='RSBU'
