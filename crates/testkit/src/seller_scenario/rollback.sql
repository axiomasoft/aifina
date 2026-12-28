SELECT CAST(
        (SELECT count(*) FROM {receipts} WHERE org_id='{org}' AND idempotency_key='metadata-contract-sale')+
        (SELECT count(*) FROM fin_journal_entry WHERE org_id='{org}' AND document_id='{doc}')+
        (SELECT count(*) FROM inv_stock_movement WHERE org_id='{org}' AND basis_id='{doc}')+
        (SELECT count(*) FROM tax_event WHERE org_id='{org}')+
        (SELECT count(*) FROM ru_vat_sales_book WHERE org_id='{org}')+
        (SELECT count(*) FROM ru_vat_purchase_book WHERE org_id='{org}')+
        (SELECT count(*) FROM ru_usn_kudir_entry WHERE org_id='{org}')+
        (SELECT count(*) FROM mkt_reward_netting_period WHERE org_id='{org}')+
        (SELECT count(*) FROM inv_cost_lot_state WHERE org_id='{org}' AND remaining_qty_micro<>1000000) AS TEXT)
