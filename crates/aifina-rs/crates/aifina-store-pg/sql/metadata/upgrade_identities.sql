ALTER TABLE ext_identity_link ADD COLUMN IF NOT EXISTS valid_from BIGINT;
ALTER TABLE ext_identity_link ADD COLUMN IF NOT EXISTS valid_to BIGINT;
ALTER TABLE ext_identity_link ADD COLUMN IF NOT EXISTS external_bigint_id BIGINT;
