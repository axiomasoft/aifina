CREATE TABLE IF NOT EXISTS public.regcloud_source_cursor (
    id TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id TEXT COLLATE "C" NOT NULL CHECK (org_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    source_code TEXT COLLATE "C" NOT NULL CHECK (length(trim(source_code)) > 0),
    cursor_token TEXT COLLATE "C" NOT NULL,
    recorded_at_ms BIGINT NOT NULL,
    PRIMARY KEY (org_id, id),
    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT
);
CREATE UNIQUE INDEX IF NOT EXISTS regcloud_source_cursor_org_source_uq ON public.regcloud_source_cursor (org_id, source_code);
CALL axioma.install_paired_force_rls('public', 'regcloud_source_cursor', 'org_id', NULL, NULL, false, false, false);
DROP TRIGGER IF EXISTS trg_worm_regcloud_source_cursor_trunc ON public.regcloud_source_cursor;
CREATE TRIGGER trg_worm_regcloud_source_cursor_trunc BEFORE TRUNCATE ON public.regcloud_source_cursor FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_worm_append_only_guard();
CREATE TABLE IF NOT EXISTS public.regcloud_raw_act (
    id TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id TEXT COLLATE "C" NOT NULL CHECK (org_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    source_cursor_id TEXT COLLATE "C" NOT NULL CHECK (source_cursor_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    source_uri TEXT COLLATE "C" NOT NULL,
    content_sha256 TEXT COLLATE "C" NOT NULL CHECK (length(content_sha256) = 64 AND content_sha256 = lower(content_sha256)),
    blob_ref TEXT COLLATE "C" NOT NULL CHECK (blob_ref = ('vault://sha256/' || content_sha256)),
    published_on TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(published_on)),
    recorded_at_ms BIGINT NOT NULL,
    PRIMARY KEY (org_id, id),
    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, source_cursor_id) REFERENCES regcloud_source_cursor (org_id, id) ON DELETE RESTRICT
);
CALL axioma.install_paired_force_rls('public', 'regcloud_raw_act', 'org_id', NULL, NULL, true, false, false);
DROP TRIGGER IF EXISTS trg_worm_regcloud_raw_act ON public.regcloud_raw_act;
CREATE TRIGGER trg_worm_regcloud_raw_act BEFORE UPDATE OR DELETE ON public.regcloud_raw_act FOR EACH ROW EXECUTE FUNCTION axioma.fn_worm_append_only_guard();
DROP TRIGGER IF EXISTS trg_worm_regcloud_raw_act_stmt ON public.regcloud_raw_act;
CREATE TRIGGER trg_worm_regcloud_raw_act_stmt BEFORE UPDATE OR DELETE ON public.regcloud_raw_act FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_worm_append_only_guard();
DROP TRIGGER IF EXISTS trg_worm_regcloud_raw_act_trunc ON public.regcloud_raw_act;
CREATE TRIGGER trg_worm_regcloud_raw_act_trunc BEFORE TRUNCATE ON public.regcloud_raw_act FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_worm_append_only_guard();
CREATE TABLE IF NOT EXISTS public.regcloud_norm_diff (
    id TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id TEXT COLLATE "C" NOT NULL CHECK (org_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    raw_act_id TEXT COLLATE "C" NOT NULL CHECK (raw_act_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    diff_jcs TEXT COLLATE "C" NOT NULL CHECK ((diff_jcs::jsonb IS NOT NULL)),
    verbatim_quote TEXT COLLATE "C" NOT NULL CHECK (length(trim(verbatim_quote)) > 0),
    effective_on TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(effective_on)),
    require_exclusion_pair_test BOOLEAN NOT NULL,
    recorded_at_ms BIGINT NOT NULL,
    PRIMARY KEY (org_id, id),
    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, raw_act_id) REFERENCES regcloud_raw_act (org_id, id) ON DELETE RESTRICT
);
CALL axioma.install_paired_force_rls('public', 'regcloud_norm_diff', 'org_id', NULL, NULL, true, false, false);
DROP TRIGGER IF EXISTS trg_worm_regcloud_norm_diff ON public.regcloud_norm_diff;
CREATE TRIGGER trg_worm_regcloud_norm_diff BEFORE UPDATE OR DELETE ON public.regcloud_norm_diff FOR EACH ROW EXECUTE FUNCTION axioma.fn_worm_append_only_guard();
DROP TRIGGER IF EXISTS trg_worm_regcloud_norm_diff_stmt ON public.regcloud_norm_diff;
CREATE TRIGGER trg_worm_regcloud_norm_diff_stmt BEFORE UPDATE OR DELETE ON public.regcloud_norm_diff FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_worm_append_only_guard();
DROP TRIGGER IF EXISTS trg_worm_regcloud_norm_diff_trunc ON public.regcloud_norm_diff;
CREATE TRIGGER trg_worm_regcloud_norm_diff_trunc BEFORE TRUNCATE ON public.regcloud_norm_diff FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_worm_append_only_guard();
CREATE TABLE IF NOT EXISTS public.regcloud_candidate_patch (
    id TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id TEXT COLLATE "C" NOT NULL CHECK (org_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    norm_diff_id TEXT COLLATE "C" NOT NULL CHECK (norm_diff_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    patch_jcs TEXT COLLATE "C" NOT NULL CHECK ((patch_jcs::jsonb IS NOT NULL)),
    candidate_sha256 BYTEA NOT NULL CHECK (length(candidate_sha256) = 32),
    extractor_provider TEXT COLLATE "C" NOT NULL CHECK (length(trim(extractor_provider)) > 0 AND extractor_provider = lower(trim(extractor_provider))),
    verifier_provider TEXT COLLATE "C" NOT NULL CHECK (length(trim(verifier_provider)) > 0 AND verifier_provider = lower(trim(verifier_provider)) AND extractor_provider <> verifier_provider),
    verification_jcs TEXT COLLATE "C" NOT NULL CHECK ((verification_jcs::jsonb IS NOT NULL)),
    recorded_at_ms BIGINT NOT NULL,
    PRIMARY KEY (org_id, id),
    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, norm_diff_id) REFERENCES regcloud_norm_diff (org_id, id) ON DELETE RESTRICT
);
CALL axioma.install_paired_force_rls('public', 'regcloud_candidate_patch', 'org_id', NULL, NULL, true, false, false);
DROP TRIGGER IF EXISTS trg_worm_regcloud_candidate_patch ON public.regcloud_candidate_patch;
CREATE TRIGGER trg_worm_regcloud_candidate_patch BEFORE UPDATE OR DELETE ON public.regcloud_candidate_patch FOR EACH ROW EXECUTE FUNCTION axioma.fn_worm_append_only_guard();
DROP TRIGGER IF EXISTS trg_worm_regcloud_candidate_patch_stmt ON public.regcloud_candidate_patch;
CREATE TRIGGER trg_worm_regcloud_candidate_patch_stmt BEFORE UPDATE OR DELETE ON public.regcloud_candidate_patch FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_worm_append_only_guard();
DROP TRIGGER IF EXISTS trg_worm_regcloud_candidate_patch_trunc ON public.regcloud_candidate_patch;
CREATE TRIGGER trg_worm_regcloud_candidate_patch_trunc BEFORE TRUNCATE ON public.regcloud_candidate_patch FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_worm_append_only_guard();
CREATE TABLE IF NOT EXISTS public.regcloud_shadow_run (
    id TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id TEXT COLLATE "C" NOT NULL CHECK (org_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    candidate_patch_id TEXT COLLATE "C" NOT NULL CHECK (candidate_patch_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    profiles_total BIGINT NOT NULL CHECK (profiles_total = 500),
    foreign_region_leak_count BIGINT NOT NULL CHECK (foreign_region_leak_count = 0),
    report_jcs TEXT COLLATE "C" NOT NULL CHECK ((report_jcs::jsonb IS NOT NULL)),
    recorded_at_ms BIGINT NOT NULL,
    PRIMARY KEY (org_id, id),
    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, candidate_patch_id) REFERENCES regcloud_candidate_patch (org_id, id) ON DELETE RESTRICT
);
CALL axioma.install_paired_force_rls('public', 'regcloud_shadow_run', 'org_id', NULL, NULL, true, false, false);
DROP TRIGGER IF EXISTS trg_worm_regcloud_shadow_run ON public.regcloud_shadow_run;
CREATE TRIGGER trg_worm_regcloud_shadow_run BEFORE UPDATE OR DELETE ON public.regcloud_shadow_run FOR EACH ROW EXECUTE FUNCTION axioma.fn_worm_append_only_guard();
DROP TRIGGER IF EXISTS trg_worm_regcloud_shadow_run_stmt ON public.regcloud_shadow_run;
CREATE TRIGGER trg_worm_regcloud_shadow_run_stmt BEFORE UPDATE OR DELETE ON public.regcloud_shadow_run FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_worm_append_only_guard();
DROP TRIGGER IF EXISTS trg_worm_regcloud_shadow_run_trunc ON public.regcloud_shadow_run;
CREATE TRIGGER trg_worm_regcloud_shadow_run_trunc BEFORE TRUNCATE ON public.regcloud_shadow_run FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_worm_append_only_guard();
CREATE TABLE IF NOT EXISTS public.regcloud_hitl_review (
    id TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id TEXT COLLATE "C" NOT NULL CHECK (org_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    shadow_run_id TEXT COLLATE "C" NOT NULL CHECK (shadow_run_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    queue TEXT COLLATE "C" NOT NULL CHECK (queue IN ('QUEUE_A','QUEUE_B','QUEUE_C')),
    decision TEXT COLLATE "C" NOT NULL CHECK (decision IN ('APPROVED','REJECTED')),
    votes_jcs TEXT COLLATE "C" NOT NULL CHECK ((votes_jcs::jsonb IS NOT NULL)),
    recorded_at_ms BIGINT NOT NULL,
    PRIMARY KEY (org_id, id),
    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, shadow_run_id) REFERENCES regcloud_shadow_run (org_id, id) ON DELETE RESTRICT
);
CALL axioma.install_paired_force_rls('public', 'regcloud_hitl_review', 'org_id', NULL, NULL, true, false, false);
DROP TRIGGER IF EXISTS trg_worm_regcloud_hitl_review ON public.regcloud_hitl_review;
CREATE TRIGGER trg_worm_regcloud_hitl_review BEFORE UPDATE OR DELETE ON public.regcloud_hitl_review FOR EACH ROW EXECUTE FUNCTION axioma.fn_worm_append_only_guard();
DROP TRIGGER IF EXISTS trg_worm_regcloud_hitl_review_stmt ON public.regcloud_hitl_review;
CREATE TRIGGER trg_worm_regcloud_hitl_review_stmt BEFORE UPDATE OR DELETE ON public.regcloud_hitl_review FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_worm_append_only_guard();
DROP TRIGGER IF EXISTS trg_worm_regcloud_hitl_review_trunc ON public.regcloud_hitl_review;
CREATE TRIGGER trg_worm_regcloud_hitl_review_trunc BEFORE TRUNCATE ON public.regcloud_hitl_review FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_worm_append_only_guard();
CREATE TABLE IF NOT EXISTS public.regcloud_tuf_ceremony (
    id TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id TEXT COLLATE "C" NOT NULL CHECK (org_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    hitl_review_id TEXT COLLATE "C" NOT NULL CHECK (hitl_review_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    target_sha256 BYTEA NOT NULL CHECK (length(target_sha256) = 32),
    targets_version BIGINT NOT NULL CHECK (targets_version > 0),
    expires_at_ms BIGINT NOT NULL CHECK (expires_at_ms > recorded_at_ms),
    signatures_jcs TEXT COLLATE "C" NOT NULL CHECK ((signatures_jcs::jsonb IS NOT NULL)),
    recorded_at_ms BIGINT NOT NULL,
    PRIMARY KEY (org_id, id),
    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, hitl_review_id) REFERENCES regcloud_hitl_review (org_id, id) ON DELETE RESTRICT
);
CALL axioma.install_paired_force_rls('public', 'regcloud_tuf_ceremony', 'org_id', NULL, NULL, true, false, false);
DROP TRIGGER IF EXISTS trg_worm_regcloud_tuf_ceremony ON public.regcloud_tuf_ceremony;
CREATE TRIGGER trg_worm_regcloud_tuf_ceremony BEFORE UPDATE OR DELETE ON public.regcloud_tuf_ceremony FOR EACH ROW EXECUTE FUNCTION axioma.fn_worm_append_only_guard();
DROP TRIGGER IF EXISTS trg_worm_regcloud_tuf_ceremony_stmt ON public.regcloud_tuf_ceremony;
CREATE TRIGGER trg_worm_regcloud_tuf_ceremony_stmt BEFORE UPDATE OR DELETE ON public.regcloud_tuf_ceremony FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_worm_append_only_guard();
DROP TRIGGER IF EXISTS trg_worm_regcloud_tuf_ceremony_trunc ON public.regcloud_tuf_ceremony;
CREATE TRIGGER trg_worm_regcloud_tuf_ceremony_trunc BEFORE TRUNCATE ON public.regcloud_tuf_ceremony FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_worm_append_only_guard();
