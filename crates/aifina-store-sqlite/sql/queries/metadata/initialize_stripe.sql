INSERT INTO inv_availability_slot(org_id,scope_kind,warehouse_id,item_variant_id,slot_no,available_qty_micro) VALUES(?1,?2,?3,?4,?5,0) ON CONFLICT DO NOTHING;
