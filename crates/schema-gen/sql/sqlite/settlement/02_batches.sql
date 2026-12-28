-- SQLite STRICT settlement batches & legs: uniqueness indexes and 2-leg compatibility view.

CREATE UNIQUE INDEX IF NOT EXISTS fin_settlement_batch_reversal_uq
    ON fin_settlement_batch (org_id, reversal_of_batch_id)
    WHERE reversal_of_batch_id IS NOT NULL;

CREATE UNIQUE INDEX IF NOT EXISTS fin_settlement_leg_batch_leg_no_uq
    ON fin_settlement_leg (org_id, batch_id, leg_no);

CREATE UNIQUE INDEX IF NOT EXISTS fin_settlement_leg_batch_item_uq
    ON fin_settlement_leg (org_id, batch_id, open_item_id);

CREATE VIEW IF NOT EXISTS fin_settlement_allocation AS
SELECT
    b.id,
    b.org_id,
    b.book_code,
    inv.open_item_id              AS invoice_item_id,
    adv.open_item_id              AS advance_item_id,
    b.allocation_mode,
    ABS(inv.delta_amount_minor)   AS allocated_amount_minor,
    ABS(inv.delta_bu_base_minor)  AS allocated_bu_base_minor,
    ABS(adv.delta_vat_minor)      AS allocated_vat_minor,
    b.clearing_entry_id,
    b.vat_deduction_entry_id,
    b.fx_realized_entry_id,
    b.created_at
FROM fin_settlement_batch b
JOIN fin_settlement_leg inv
  ON inv.org_id = b.org_id AND inv.batch_id = b.id AND inv.leg_role = 'DEBIT_OBLIGATION'
JOIN fin_settlement_leg adv
  ON adv.org_id = b.org_id AND adv.batch_id = b.id AND adv.leg_role = 'CREDIT_SETTLEMENT'
WHERE b.expected_legs = 2;
