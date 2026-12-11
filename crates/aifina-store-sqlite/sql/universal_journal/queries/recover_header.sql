UPDATE journal_upgrade_headers SET posting_group_id=?3,recon_bridge_code=?4,economic_date=?5,doc_signed_on=?6,
 sequence=(SELECT sequence FROM fin_posting_group WHERE org_id=?1 AND id=?3),group_count=?7,request_hash=?8,
 exact_emissions=?9,is_sensitive_entry=?10,direction_id=?11,storno_mode=?12,storno_scope=?13,
 tax_period_nu=?14,vat_period=?15,vat_sheet_kind=?16 WHERE org_id=?1 AND id=?2 AND posting_group_id IS NULL;
