INSERT INTO ru_usn_lot_event (
    org_id, id, filing_unit_id, lot_lattice_id, tax_event_id,
    source_entry_id, source_line_id, operation_date, lattice_rev, event_kind,
    delta_qty_rec_micro, delta_sold_qty_micro, delta_written_off_qty_micro,
    delta_cost_net_minor, delta_input_vat_minor, delta_paid_minor)
VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16)
