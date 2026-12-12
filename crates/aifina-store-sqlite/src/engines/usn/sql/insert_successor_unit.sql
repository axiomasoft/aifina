INSERT INTO tax_filing_unit (
    id, tenant_id, org_id, parent_filing_unit_id, jurisdiction_id, regime_id,
    reporting_currency, reporting_exponent, coa_profile_ref, effective_from, recorded_at_ms
)
SELECT $1, tenant_id, org_id, parent_filing_unit_id, jurisdiction_id, $2,
       reporting_currency, reporting_exponent, coa_profile_ref, $3, $7
FROM tax_filing_unit
WHERE org_id = $4 AND tenant_id = $5 AND id = $6
