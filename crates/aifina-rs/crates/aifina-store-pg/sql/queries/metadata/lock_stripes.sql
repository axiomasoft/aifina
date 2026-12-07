SELECT slot_no,available_qty_micro FROM inv_availability_slot WHERE org_id=$1 AND scope_kind=$2 AND warehouse_id=$3 AND item_variant_id=$4 ORDER BY slot_no FOR UPDATE;
