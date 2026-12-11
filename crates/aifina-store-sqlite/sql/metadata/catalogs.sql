CREATE INDEX IF NOT EXISTS ref_direction_path_idx ON ref_direction(org_id,hierarchy_path);
CREATE UNIQUE INDEX IF NOT EXISTS party_fingerprint_uq ON party_party(org_id,dedup_fingerprint) WHERE dedup_fingerprint IS NOT NULL;
CREATE TRIGGER IF NOT EXISTS party_private_insert BEFORE INSERT ON party_party
WHEN NEW.kind='person' AND (NEW.name <> 'Физлицо #' || NEW.id OR NEW.pii_subject_id IS NULL OR NEW.name_sort_key NOT IN (NEW.name,'физлицо #' || lower(NEW.id)))
BEGIN SELECT RAISE(ABORT,'INV-PII-ZERO-LEDGER'); END;
CREATE TRIGGER IF NOT EXISTS party_private_update BEFORE UPDATE ON party_party
WHEN NEW.kind='person' AND (NEW.name <> 'Физлицо #' || NEW.id OR NEW.pii_subject_id IS NULL OR NEW.name_sort_key NOT IN (NEW.name,'физлицо #' || lower(NEW.id)))
BEGIN SELECT RAISE(ABORT,'INV-PII-ZERO-LEDGER'); END;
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
CREATE TRIGGER IF NOT EXISTS ext_identity_overlap BEFORE INSERT ON ext_identity_link
WHEN EXISTS(SELECT 1 FROM ext_identity_link l WHERE l.org_id=NEW.org_id AND l.external_system=NEW.external_system AND l.entity_kind=NEW.entity_kind AND l.external_id=NEW.external_id
AND (l.valid_to IS NULL OR COALESCE(NEW.valid_from,NEW.created_at)<l.valid_to) AND (NEW.valid_to IS NULL OR COALESCE(l.valid_from,l.created_at)<NEW.valid_to))
BEGIN SELECT RAISE(ABORT,'ERR_TEMPORAL_OVERLAP'); END;
CREATE TRIGGER IF NOT EXISTS article_class_insert BEFORE INSERT ON ref_article WHEN NOT (NEW.article_kind IN ('PNL_REV','PNL_EXP','CF_OP','CF_INV','CF_FIN','BALANCE_OTHER') AND NEW.nu_deductible_mode IN ('DEDUCTIBLE_100','NORMATIVE_4PCT_FOT','NORMATIVE_1PCT_REV','NON_DEDUCTIBLE_270'))
BEGIN SELECT RAISE(ABORT,'invalid article classification'); END;
CREATE TRIGGER IF NOT EXISTS article_class_update BEFORE UPDATE ON ref_article WHEN NOT (NEW.article_kind IN ('PNL_REV','PNL_EXP','CF_OP','CF_INV','CF_FIN','BALANCE_OTHER') AND NEW.nu_deductible_mode IN ('DEDUCTIBLE_100','NORMATIVE_4PCT_FOT','NORMATIVE_1PCT_REV','NON_DEDUCTIBLE_270'))
BEGIN SELECT RAISE(ABORT,'invalid article classification'); END;
