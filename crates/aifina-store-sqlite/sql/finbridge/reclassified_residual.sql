SELECT i.id FROM fin_open_item i
JOIN ru_vat_advance_ledger a ON a.org_id=i.org_id AND a.open_item_id=i.id AND a.open_vat_minor=i.open_vat_minor
JOIN tax_filing_unit u ON u.org_id=i.org_id AND u.id=$3
WHERE u.tenant_id=$1 AND i.org_id=$2 AND i.id=$4 AND i.open_amount_minor=$5 AND i.open_vat_minor=$6
