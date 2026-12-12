INSERT INTO tax_regime (
    id, org_id, created_at, code, name_i18n, payer_kinds, compatible_with,
    pack_install_id, jurisdiction_id, name, tax_family, accounting_basis,
    deduction_mode, filing_cadence, valid_from, recorded_at_ms, config_json
)
VALUES (
    $1, $2, $13, $3, '{}', '[]', '[]',
    $4, $5, $6, $7, $8,
    $9, $10, $11, $13, json(CAST($12 AS TEXT))
)
