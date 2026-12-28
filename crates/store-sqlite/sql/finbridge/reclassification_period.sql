SELECT l.lock_status FROM tax_period_lock l
JOIN tax_filing_unit u ON u.org_id=l.org_id AND u.id=l.filing_unit_id
WHERE u.tenant_id=$1 AND l.org_id=$2 AND l.filing_unit_id=$3
    AND CAST(l.period_start AS TEXT)<=$4 AND CAST(l.period_end AS TEXT)>=$4
