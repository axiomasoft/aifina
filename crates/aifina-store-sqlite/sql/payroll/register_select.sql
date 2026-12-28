SELECT id, person_id, employment_id, direction_id, in_period_month, for_period_month,
       component_code, amount_minor, is_sensitive_entry, source_import_key, source_import_digest, posted_entry_id
FROM pay_calc_register
WHERE org_id = ?1
