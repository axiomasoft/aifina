INSERT INTO accum_generic_movement(org_id,id,seq,economic_date,recorder_doc_id,scope_kind,warehouse_id,item_variant_id,movement_sign,qty_micro,amount_minor,is_red_storno,direction_id,currency)
SELECT $1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,(corrects_doc_id IS NOT NULL),direction_id,currency FROM doc_header WHERE org_id=$1 AND id=$5;
