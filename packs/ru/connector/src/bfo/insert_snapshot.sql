INSERT INTO tax_return_snapshot(
    org_id, id, filing_unit_id, form_code, reporting_period, status,
    cel_critical_refusal_count, pack_id, pack_sha256, rule_snapshot_hash,
    regional_overlays_jcs, engine_version, xsd_sha256, cel_rules_sha256,
    knowledge_cutoff_at, input_snapshot_jcs, input_snapshot_sha256, exported_stale_pack
) VALUES ($1,$2,$3,'0710099',$4,'READY_FOR_SIGN',0,$5,$6,$7,'[]',$8,$9,$10,$11,$12,$13,FALSE)
