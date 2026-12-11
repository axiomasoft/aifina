CREATE INDEX IF NOT EXISTS ref_direction_path_idx ON ref_direction(org_id,hierarchy_path);
CREATE UNIQUE INDEX IF NOT EXISTS party_fingerprint_uq ON party_party(org_id,dedup_fingerprint) WHERE dedup_fingerprint IS NOT NULL;
ALTER TABLE party_party DROP CONSTRAINT IF EXISTS chk_party_person_privacy;
ALTER TABLE party_party ADD CONSTRAINT chk_party_person_privacy CHECK (kind <> 'person' OR (name = 'Физлицо #' || id AND pii_subject_id IS NOT NULL AND name_sort_key=lower(name)));
CREATE INDEX IF NOT EXISTS custom_data_search_idx ON cst_record USING GIN(data_json jsonb_path_ops);
DROP POLICY IF EXISTS custom_record_sandbox ON cst_record;
CREATE POLICY custom_record_sandbox ON cst_record AS RESTRICTIVE FOR ALL TO axioma_app USING (is_sandbox = (SELECT axioma.is_sandbox())) WITH CHECK (is_sandbox = (SELECT axioma.is_sandbox()));
DROP POLICY IF EXISTS custom_link_sandbox ON cst_module_link;
CREATE POLICY custom_link_sandbox ON cst_module_link AS RESTRICTIVE FOR ALL TO axioma_app USING (is_sandbox = (SELECT axioma.is_sandbox())) WITH CHECK (is_sandbox = (SELECT axioma.is_sandbox()));
INSERT INTO party_identifier_scheme(id,created_at,scheme_key,validation) VALUES
('sch_00000000000000000000000001',0,'ru.inn','{}'),
('sch_00000000000000000000000002',0,'ru.kpp','{}'),
('sch_00000000000000000000000003',0,'ru.ogrn','{}'),
('sch_00000000000000000000000004',0,'ru.ogrnip','{}'),
('sch_00000000000000000000000005',0,'ru.snils','{}'),
('sch_00000000000000000000000006',0,'ru.okpo','{}'),
('sch_00000000000000000000000007',0,'1c.guid','{}'),
('sch_00000000000000000000000008',0,'edo.participant_id','{}')
ON CONFLICT(scheme_key) DO NOTHING;
DROP INDEX IF EXISTS ext_identity_link_uq;
ALTER TABLE ext_identity_link DROP CONSTRAINT IF EXISTS ext_identity_active_range;
ALTER TABLE ext_identity_link ADD CONSTRAINT ext_identity_active_range EXCLUDE USING gist(org_id WITH =,external_system WITH =,entity_kind WITH =,external_id WITH =,int8range(COALESCE(valid_from,created_at),valid_to,'[)') WITH &&);
ALTER TABLE ref_article DROP CONSTRAINT IF EXISTS article_classification;
ALTER TABLE ref_article ADD CONSTRAINT article_classification CHECK (article_kind IN ('PNL_REV','PNL_EXP','CF_OP','CF_INV','CF_FIN','BALANCE_OTHER') AND nu_deductible_mode IN ('DEDUCTIBLE_100','NORMATIVE_4PCT_FOT','NORMATIVE_1PCT_REV','NON_DEDUCTIBLE_270')) NOT VALID;
