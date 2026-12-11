INSERT INTO ru_usn_kudir_lot_lattice (
    org_id, id, filing_unit_id, root_cost_lot_id, item_variant_id, currency_code, lattice_rev,
    received_on, is_received_in_stock, qty_rec_micro, sold_qty_cum_micro, written_off_qty_micro, cost_net_minor, input_vat_minor,
    gross_tot_minor, paid_cum_minor, recognized_net_cum_minor,
    recognized_vat_cum_minor, vat_kudir_mode, expense_category, paid_on)
VALUES ($1, $2, $3, $4, $5, $6, $7, NULLIF($8, ''), $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19, $20, NULLIF($21, ''))
ON CONFLICT(org_id, root_cost_lot_id) DO UPDATE SET
    vat_kudir_mode=excluded.vat_kudir_mode,
    lattice_rev=excluded.lattice_rev,
    received_on=excluded.received_on,
    is_received_in_stock=excluded.is_received_in_stock,
    qty_rec_micro=excluded.qty_rec_micro,
    sold_qty_cum_micro=excluded.sold_qty_cum_micro,
    written_off_qty_micro=excluded.written_off_qty_micro,
    cost_net_minor=excluded.cost_net_minor,
    input_vat_minor=excluded.input_vat_minor,
    gross_tot_minor=excluded.gross_tot_minor,
    paid_cum_minor=excluded.paid_cum_minor,
    recognized_net_cum_minor=excluded.recognized_net_cum_minor,
    recognized_vat_cum_minor=excluded.recognized_vat_cum_minor,
    paid_on=excluded.paid_on
WHERE ru_usn_kudir_lot_lattice.lattice_rev=excluded.lattice_rev-1
