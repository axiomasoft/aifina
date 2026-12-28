-- CoA & Dimensions Data Plane Migration Part 2/3 (PG 19):
-- Ensures `fin_coa_profile`, `fin_dimension_set`, `fin_dimension_set_entry` (Paired FORCE RLS + WORM)
-- and `fin_journal_line` hot-slot / `open_item_id` / `dimension_set_id` columns + composite FKs.

CREATE TABLE IF NOT EXISTS public.fin_coa_profile (
    org_id TEXT COLLATE "C" NOT NULL CHECK (org_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    profile_id TEXT COLLATE "C" NOT NULL,
    book_scope TEXT COLLATE "C" NOT NULL CHECK (book_scope IN ('RSBU', 'MGMT', 'MGMT_ELIM', 'SHARED')),
    profile_version BIGINT NOT NULL CHECK (profile_version >= 1),
    profile_sha256 TEXT COLLATE "C" NOT NULL,
    installed_at BIGINT NOT NULL,
    updated_at BIGINT NOT NULL,
    PRIMARY KEY (org_id, profile_id),
    CONSTRAINT chk_fin_coa_profile_sha256_hex CHECK (profile_sha256 ~ '^[0-9a-f]{64}$')
);
CALL axioma.install_paired_force_rls('public', 'fin_coa_profile', 'org_id', NULL, NULL, false, false, false);
DROP TRIGGER IF EXISTS trg_worm_fin_coa_profile_trunc ON public.fin_coa_profile;
CREATE TRIGGER trg_worm_fin_coa_profile_trunc BEFORE TRUNCATE ON public.fin_coa_profile
    FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_worm_append_only_guard();

CREATE TABLE IF NOT EXISTS public.fin_dimension_set (
    id TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id TEXT COLLATE "C" NOT NULL CHECK (org_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    created_at BIGINT NOT NULL,
    canonical_blake3_hex TEXT COLLATE "C" NOT NULL,
    dims_jcs TEXT COLLATE "C" NOT NULL CHECK ((dims_jcs::jsonb IS NOT NULL)),
    dim_count BIGINT NOT NULL CHECK (dim_count BETWEEN 1 AND 16),
    PRIMARY KEY (org_id, id),
    CONSTRAINT chk_fin_dimension_set_blake3_hex CHECK (canonical_blake3_hex ~ '^[0-9a-f]{64}$')
);
CREATE UNIQUE INDEX IF NOT EXISTS fin_dimension_set_org_blake3_uq
    ON public.fin_dimension_set (org_id, canonical_blake3_hex);
CALL axioma.install_paired_force_rls('public', 'fin_dimension_set', 'org_id', NULL, NULL, true, false, false);
DROP TRIGGER IF EXISTS trg_worm_fin_dimension_set ON public.fin_dimension_set;
CREATE TRIGGER trg_worm_fin_dimension_set BEFORE UPDATE OR DELETE ON public.fin_dimension_set
    FOR EACH ROW EXECUTE FUNCTION axioma.fn_worm_append_only_guard();
DROP TRIGGER IF EXISTS trg_worm_fin_dimension_set_stmt ON public.fin_dimension_set;
CREATE TRIGGER trg_worm_fin_dimension_set_stmt BEFORE UPDATE OR DELETE ON public.fin_dimension_set
    FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_worm_append_only_guard();
DROP TRIGGER IF EXISTS trg_worm_fin_dimension_set_trunc ON public.fin_dimension_set;
CREATE TRIGGER trg_worm_fin_dimension_set_trunc BEFORE TRUNCATE ON public.fin_dimension_set
    FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_worm_append_only_guard();

CREATE TABLE IF NOT EXISTS public.fin_dimension_set_entry (
    org_id TEXT COLLATE "C" NOT NULL CHECK (org_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    dimension_set_id TEXT COLLATE "C" NOT NULL CHECK (dimension_set_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    dim_type_code TEXT COLLATE "C" NOT NULL CHECK (dim_type_code IN ('ITEM', 'WAREHOUSE', 'COST_LOT', 'FA_ASSET', 'LEASE_CONTRACT', 'MP_CABINET', 'CST_OBJECT', 'TAX_OBLIGATION', 'IGK_REF')),
    target_ulid TEXT COLLATE "C" NOT NULL CHECK (target_ulid ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    PRIMARY KEY (org_id, dimension_set_id, dim_type_code),
    FOREIGN KEY (org_id, dimension_set_id) REFERENCES public.fin_dimension_set (org_id, id) ON DELETE RESTRICT
);
CREATE INDEX IF NOT EXISTS fin_dim_entry_reverse_lookup_idx
    ON public.fin_dimension_set_entry (org_id, dim_type_code, target_ulid, dimension_set_id);
CALL axioma.install_paired_force_rls('public', 'fin_dimension_set_entry', 'org_id', NULL, NULL, true, false, false);
DROP TRIGGER IF EXISTS trg_worm_fin_dimension_set_entry ON public.fin_dimension_set_entry;
CREATE TRIGGER trg_worm_fin_dimension_set_entry BEFORE UPDATE OR DELETE ON public.fin_dimension_set_entry
    FOR EACH ROW EXECUTE FUNCTION axioma.fn_worm_append_only_guard();
DROP TRIGGER IF EXISTS trg_worm_fin_dimension_set_entry_stmt ON public.fin_dimension_set_entry;
CREATE TRIGGER trg_worm_fin_dimension_set_entry_stmt BEFORE UPDATE OR DELETE ON public.fin_dimension_set_entry
    FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_worm_append_only_guard();
DROP TRIGGER IF EXISTS trg_worm_fin_dimension_set_entry_trunc ON public.fin_dimension_set_entry;
CREATE TRIGGER trg_worm_fin_dimension_set_entry_trunc BEFORE TRUNCATE ON public.fin_dimension_set_entry
    FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_worm_append_only_guard();

-- Ensure `fin_journal_line` carries all 4 hot slots + `dimension_set_id` + dedicated `open_item_id`
-- with composite `(org_id, <slot>)` FKs (`ON DELETE RESTRICT`).
DO $$
BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM information_schema.columns
        WHERE table_schema = 'public' AND table_name = 'fin_journal_line' AND column_name = 'contract_id'
    ) THEN
        ALTER TABLE public.fin_journal_line
            ADD COLUMN contract_id TEXT COLLATE "C" CHECK (contract_id IS NULL OR contract_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$');
    END IF;
    IF NOT EXISTS (
        SELECT 1 FROM information_schema.columns
        WHERE table_schema = 'public' AND table_name = 'fin_journal_line' AND column_name = 'dimension_set_id'
    ) THEN
        ALTER TABLE public.fin_journal_line
            ADD COLUMN dimension_set_id TEXT COLLATE "C" CHECK (dimension_set_id IS NULL OR dimension_set_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$');
    END IF;
    IF NOT EXISTS (
        SELECT 1 FROM information_schema.columns
        WHERE table_schema = 'public' AND table_name = 'fin_journal_line' AND column_name = 'open_item_id'
    ) THEN
        ALTER TABLE public.fin_journal_line
            ADD COLUMN open_item_id TEXT COLLATE "C" CHECK (open_item_id IS NULL OR open_item_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$');
    END IF;

    IF NOT EXISTS (SELECT 1 FROM pg_constraint WHERE conrelid = 'public.fin_journal_line'::regclass AND conname = 'fk_fin_jline_party') THEN
        ALTER TABLE public.fin_journal_line
            ADD CONSTRAINT fk_fin_jline_party FOREIGN KEY (org_id, party_id) REFERENCES public.party_party (org_id, id) ON DELETE RESTRICT;
    END IF;
    IF NOT EXISTS (SELECT 1 FROM pg_constraint WHERE conrelid = 'public.fin_journal_line'::regclass AND conname = 'fk_fin_jline_contract') THEN
        ALTER TABLE public.fin_journal_line
            ADD CONSTRAINT fk_fin_jline_contract FOREIGN KEY (org_id, contract_id) REFERENCES public.cat_contract (org_id, id) ON DELETE RESTRICT;
    END IF;
    IF NOT EXISTS (SELECT 1 FROM pg_constraint WHERE conrelid = 'public.fin_journal_line'::regclass AND conname = 'fk_fin_jline_direction') THEN
        ALTER TABLE public.fin_journal_line
            ADD CONSTRAINT fk_fin_jline_direction FOREIGN KEY (org_id, direction_id) REFERENCES public.ref_direction (org_id, id) ON DELETE RESTRICT;
    END IF;
    IF NOT EXISTS (SELECT 1 FROM pg_constraint WHERE conrelid = 'public.fin_journal_line'::regclass AND conname = 'fk_fin_jline_article') THEN
        ALTER TABLE public.fin_journal_line
            ADD CONSTRAINT fk_fin_jline_article FOREIGN KEY (org_id, article_id) REFERENCES public.ref_article (org_id, id) ON DELETE RESTRICT;
    END IF;
    IF NOT EXISTS (SELECT 1 FROM pg_constraint WHERE conrelid = 'public.fin_journal_line'::regclass AND conname = 'fk_fin_jline_dimension_set') THEN
        ALTER TABLE public.fin_journal_line
            ADD CONSTRAINT fk_fin_jline_dimension_set FOREIGN KEY (org_id, dimension_set_id) REFERENCES public.fin_dimension_set (org_id, id) ON DELETE RESTRICT;
    END IF;
END $$;
