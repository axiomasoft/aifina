UPDATE inv_availability_slot SET available_qty_micro=available_qty_micro-$6 WHERE org_id=$1 AND scope_kind=$2 AND warehouse_id=$3 AND item_variant_id=$4 AND slot_no=$5 AND available_qty_micro >= $6;
