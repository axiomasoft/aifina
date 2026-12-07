INSERT INTO public.fin_settlement_leg (
    id, org_id, batch_id, leg_no, open_item_id, leg_role,
    delta_amount_minor, delta_bu_base_minor, delta_nu_base_minor,
    delta_vat_minor, created_at
) VALUES (
    $1, $2, $3, $4, $5, $6,
    $7, $8, $9,
    $10, $11
);
