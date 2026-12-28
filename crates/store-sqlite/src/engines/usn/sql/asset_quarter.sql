SELECT l.id AS lot_id, l.root_cost_lot_id, l.filing_unit_id, l.currency_code,
       e.tax_event_id, e.source_entry_id, d.document_id, c.cost_date AS commissioned_on,
       a.disposed_on, CAST(r.nu_life_months AS TEXT) AS life,
       MAX(p.operation_date) AS paid_on,
       CAST(SUM(p.delta_paid_minor) AS TEXT) AS paid,
       CAST(c.cost_minor + d.tax_amount_minor AS TEXT) AS gross
FROM ru_usn_kudir_lot_lattice l
JOIN ru_usn_lot_event e ON e.org_id=l.org_id AND e.lot_lattice_id=l.id AND e.event_kind='RECEIPT'
JOIN cip_cost_item_08 c ON c.org_id=e.org_id AND c.id=e.source_line_id
JOIN doc_line d ON d.org_id=c.org_id AND d.id=c.id
JOIN fa_asset a ON a.org_id=c.org_id AND a.id=c.asset_id
JOIN fa_asset_revision r ON r.org_id=c.org_id AND r.asset_id=a.id AND r.valid_from=c.cost_date AND r.superseded_at IS NULL
JOIN ru_usn_lot_event p ON p.org_id=l.org_id AND p.lot_lattice_id=l.id AND p.event_kind='SUPPLIER_PAY'
WHERE l.org_id=$1 AND c.cost_date<=$2 AND p.operation_date<=$2 AND l.expense_category='FA_QUARTERLY_SHARE'
GROUP BY l.id,l.root_cost_lot_id,l.filing_unit_id,l.currency_code,e.tax_event_id,e.source_entry_id,d.document_id,c.cost_date,a.disposed_on,r.nu_life_months,c.cost_minor,d.tax_amount_minor
ORDER BY l.filing_unit_id,l.id
