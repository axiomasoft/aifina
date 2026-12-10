INSERT INTO finbridge_balance (tenant_id, org_id, id, source_fact_ref, basis_ref, balance_kind, currency,
    gross_minor, vat_minor)
VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
