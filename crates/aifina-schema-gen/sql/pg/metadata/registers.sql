CREATE INDEX IF NOT EXISTS accumulation_tail_idx ON accum_generic_movement(org_id,scope_kind,warehouse_id,item_variant_id,direction_id,currency,economic_date,seq);
CREATE INDEX IF NOT EXISTS party_known_idx ON party_party_version(org_id,party_id,recorded_at);
CREATE INDEX IF NOT EXISTS info_known_idx ON info_register_version(org_id,resource_id,recorded_at);
CREATE UNIQUE INDEX IF NOT EXISTS doc_correction_original_uq ON doc_header(org_id,corrects_doc_id) WHERE corrects_doc_id IS NOT NULL;
