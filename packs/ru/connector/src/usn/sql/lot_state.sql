SELECT id, filing_unit_id, item_variant_id, expense_category, currency_code, vat_kudir_mode, received_on, paid_on,
       CAST(lattice_rev AS TEXT) AS rev,
       CAST(qty_rec_micro AS TEXT) AS qty,
       CAST(sold_qty_cum_micro AS TEXT) AS sold,
       CAST(written_off_qty_micro AS TEXT) AS shortage,
       CAST(cost_net_minor AS TEXT) AS net,
       CAST(input_vat_minor AS TEXT) AS vat,
       CAST(paid_cum_minor AS TEXT) AS paid,
       CAST(recognized_net_cum_minor AS TEXT) AS recognized_net,
       CAST(recognized_vat_cum_minor AS TEXT) AS recognized_vat
FROM ru_usn_kudir_lot_lattice
WHERE org_id=$1
  AND root_cost_lot_id=$2
