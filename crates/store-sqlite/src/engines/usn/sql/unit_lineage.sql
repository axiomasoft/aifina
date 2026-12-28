WITH RECURSIVE chain(id, superseded_by_id, effective_from, effective_to, sup) AS (
    SELECT id, superseded_by_id, effective_from, effective_to, CAST(superseded_at_ms AS TEXT)
    FROM tax_filing_unit
    WHERE org_id = $1 AND tenant_id = $2 AND id = $3
    UNION
    SELECT u.id, u.superseded_by_id, u.effective_from, u.effective_to, CAST(u.superseded_at_ms AS TEXT)
    FROM tax_filing_unit u
    JOIN chain c ON u.org_id = $1 AND u.tenant_id = $2
                AND (u.superseded_by_id = c.id OR u.id = c.superseded_by_id)
)
SELECT id, effective_from, effective_to, sup
FROM chain
ORDER BY effective_from ASC, id ASC
