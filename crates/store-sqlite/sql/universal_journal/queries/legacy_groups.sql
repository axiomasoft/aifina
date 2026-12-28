SELECT org_id,id,effective_date,CAST(payload AS text) FROM fin_posting_group WHERE recon_bridge_code IS NULL ORDER BY org_id,sequence,id;
