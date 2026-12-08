CREATE TABLE IF NOT EXISTS regcloud_source_cursor (
    id TEXT NOT NULL COLLATE BINARY CHECK (length(id) BETWEEN 30 AND 31),
    org_id TEXT NOT NULL COLLATE BINARY CHECK (length(org_id) BETWEEN 30 AND 31),
    source_code TEXT NOT NULL COLLATE BINARY CHECK (length(trim(source_code)) > 0),
    cursor_token TEXT NOT NULL COLLATE BINARY,
    recorded_at_ms INTEGER NOT NULL,
    PRIMARY KEY (org_id, id),
    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT
) STRICT;
CREATE UNIQUE INDEX IF NOT EXISTS regcloud_source_cursor_org_source_uq ON regcloud_source_cursor (org_id, source_code);
CREATE TABLE IF NOT EXISTS regcloud_raw_act (
    id TEXT NOT NULL COLLATE BINARY CHECK (length(id) BETWEEN 30 AND 31),
    org_id TEXT NOT NULL COLLATE BINARY CHECK (length(org_id) BETWEEN 30 AND 31),
    source_cursor_id TEXT NOT NULL COLLATE BINARY CHECK (length(source_cursor_id) BETWEEN 30 AND 31),
    source_uri TEXT NOT NULL COLLATE BINARY,
    content_sha256 TEXT NOT NULL COLLATE BINARY CHECK (length(content_sha256) = 64 AND content_sha256 = lower(content_sha256)),
    blob_ref TEXT NOT NULL COLLATE BINARY CHECK (blob_ref = ('vault://sha256/' || content_sha256)),
    published_on TEXT NOT NULL COLLATE BINARY CHECK (length(published_on) = 10 AND date(published_on, '+0 days') IS published_on),
    recorded_at_ms INTEGER NOT NULL,
    PRIMARY KEY (org_id, id),
    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, source_cursor_id) REFERENCES regcloud_source_cursor (org_id, id) ON DELETE RESTRICT
) STRICT;
CREATE TRIGGER IF NOT EXISTS trg_sqlite_worm_regcloud_raw_act_upd BEFORE UPDATE ON regcloud_raw_act BEGIN SELECT RAISE(ABORT, 'ERR_WORM_IMMUTABLE'); END;
CREATE TRIGGER IF NOT EXISTS trg_sqlite_worm_regcloud_raw_act_del BEFORE DELETE ON regcloud_raw_act BEGIN SELECT RAISE(ABORT, 'ERR_WORM_IMMUTABLE'); END;
CREATE TABLE IF NOT EXISTS regcloud_norm_diff (
    id TEXT NOT NULL COLLATE BINARY CHECK (length(id) BETWEEN 30 AND 31),
    org_id TEXT NOT NULL COLLATE BINARY CHECK (length(org_id) BETWEEN 30 AND 31),
    raw_act_id TEXT NOT NULL COLLATE BINARY CHECK (length(raw_act_id) BETWEEN 30 AND 31),
    diff_jcs TEXT NOT NULL CHECK (json_valid(diff_jcs) = 1),
    verbatim_quote TEXT NOT NULL COLLATE BINARY CHECK (length(trim(verbatim_quote)) > 0),
    effective_on TEXT NOT NULL COLLATE BINARY CHECK (length(effective_on) = 10 AND date(effective_on, '+0 days') IS effective_on),
    require_exclusion_pair_test INTEGER NOT NULL CHECK (require_exclusion_pair_test IN (0, 1)),
    recorded_at_ms INTEGER NOT NULL,
    PRIMARY KEY (org_id, id),
    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, raw_act_id) REFERENCES regcloud_raw_act (org_id, id) ON DELETE RESTRICT
) STRICT;
CREATE TRIGGER IF NOT EXISTS trg_sqlite_worm_regcloud_norm_diff_upd BEFORE UPDATE ON regcloud_norm_diff BEGIN SELECT RAISE(ABORT, 'ERR_WORM_IMMUTABLE'); END;
CREATE TRIGGER IF NOT EXISTS trg_sqlite_worm_regcloud_norm_diff_del BEFORE DELETE ON regcloud_norm_diff BEGIN SELECT RAISE(ABORT, 'ERR_WORM_IMMUTABLE'); END;
CREATE TABLE IF NOT EXISTS regcloud_candidate_patch (
    id TEXT NOT NULL COLLATE BINARY CHECK (length(id) BETWEEN 30 AND 31),
    org_id TEXT NOT NULL COLLATE BINARY CHECK (length(org_id) BETWEEN 30 AND 31),
    norm_diff_id TEXT NOT NULL COLLATE BINARY CHECK (length(norm_diff_id) BETWEEN 30 AND 31),
    patch_jcs TEXT NOT NULL CHECK (json_valid(patch_jcs) = 1),
    candidate_sha256 BLOB NOT NULL CHECK (length(candidate_sha256) = 32),
    extractor_provider TEXT NOT NULL COLLATE BINARY CHECK (length(trim(extractor_provider)) > 0 AND extractor_provider = lower(trim(extractor_provider))),
    verifier_provider TEXT NOT NULL COLLATE BINARY CHECK (length(trim(verifier_provider)) > 0 AND verifier_provider = lower(trim(verifier_provider)) AND extractor_provider <> verifier_provider),
    verification_jcs TEXT NOT NULL CHECK (json_valid(verification_jcs) = 1),
    recorded_at_ms INTEGER NOT NULL,
    PRIMARY KEY (org_id, id),
    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, norm_diff_id) REFERENCES regcloud_norm_diff (org_id, id) ON DELETE RESTRICT
) STRICT;
CREATE TRIGGER IF NOT EXISTS trg_sqlite_worm_regcloud_candidate_patch_upd BEFORE UPDATE ON regcloud_candidate_patch BEGIN SELECT RAISE(ABORT, 'ERR_WORM_IMMUTABLE'); END;
CREATE TRIGGER IF NOT EXISTS trg_sqlite_worm_regcloud_candidate_patch_del BEFORE DELETE ON regcloud_candidate_patch BEGIN SELECT RAISE(ABORT, 'ERR_WORM_IMMUTABLE'); END;
CREATE TABLE IF NOT EXISTS regcloud_shadow_run (
    id TEXT NOT NULL COLLATE BINARY CHECK (length(id) BETWEEN 30 AND 31),
    org_id TEXT NOT NULL COLLATE BINARY CHECK (length(org_id) BETWEEN 30 AND 31),
    candidate_patch_id TEXT NOT NULL COLLATE BINARY CHECK (length(candidate_patch_id) BETWEEN 30 AND 31),
    profiles_total INTEGER NOT NULL CHECK (profiles_total = 500),
    foreign_region_leak_count INTEGER NOT NULL CHECK (foreign_region_leak_count = 0),
    report_jcs TEXT NOT NULL CHECK (json_valid(report_jcs) = 1),
    recorded_at_ms INTEGER NOT NULL,
    PRIMARY KEY (org_id, id),
    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, candidate_patch_id) REFERENCES regcloud_candidate_patch (org_id, id) ON DELETE RESTRICT
) STRICT;
CREATE TRIGGER IF NOT EXISTS trg_sqlite_worm_regcloud_shadow_run_upd BEFORE UPDATE ON regcloud_shadow_run BEGIN SELECT RAISE(ABORT, 'ERR_WORM_IMMUTABLE'); END;
CREATE TRIGGER IF NOT EXISTS trg_sqlite_worm_regcloud_shadow_run_del BEFORE DELETE ON regcloud_shadow_run BEGIN SELECT RAISE(ABORT, 'ERR_WORM_IMMUTABLE'); END;
CREATE TABLE IF NOT EXISTS regcloud_hitl_review (
    id TEXT NOT NULL COLLATE BINARY CHECK (length(id) BETWEEN 30 AND 31),
    org_id TEXT NOT NULL COLLATE BINARY CHECK (length(org_id) BETWEEN 30 AND 31),
    shadow_run_id TEXT NOT NULL COLLATE BINARY CHECK (length(shadow_run_id) BETWEEN 30 AND 31),
    queue TEXT NOT NULL COLLATE BINARY CHECK (queue IN ('QUEUE_A','QUEUE_B','QUEUE_C')),
    decision TEXT NOT NULL COLLATE BINARY CHECK (decision IN ('APPROVED','REJECTED')),
    votes_jcs TEXT NOT NULL CHECK (json_valid(votes_jcs) = 1),
    recorded_at_ms INTEGER NOT NULL,
    PRIMARY KEY (org_id, id),
    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, shadow_run_id) REFERENCES regcloud_shadow_run (org_id, id) ON DELETE RESTRICT
) STRICT;
CREATE TRIGGER IF NOT EXISTS trg_sqlite_worm_regcloud_hitl_review_upd BEFORE UPDATE ON regcloud_hitl_review BEGIN SELECT RAISE(ABORT, 'ERR_WORM_IMMUTABLE'); END;
CREATE TRIGGER IF NOT EXISTS trg_sqlite_worm_regcloud_hitl_review_del BEFORE DELETE ON regcloud_hitl_review BEGIN SELECT RAISE(ABORT, 'ERR_WORM_IMMUTABLE'); END;
CREATE TABLE IF NOT EXISTS regcloud_tuf_ceremony (
    id TEXT NOT NULL COLLATE BINARY CHECK (length(id) BETWEEN 30 AND 31),
    org_id TEXT NOT NULL COLLATE BINARY CHECK (length(org_id) BETWEEN 30 AND 31),
    hitl_review_id TEXT NOT NULL COLLATE BINARY CHECK (length(hitl_review_id) BETWEEN 30 AND 31),
    target_sha256 BLOB NOT NULL CHECK (length(target_sha256) = 32),
    targets_version INTEGER NOT NULL CHECK (targets_version > 0),
    expires_at_ms INTEGER NOT NULL CHECK (expires_at_ms > recorded_at_ms),
    signatures_jcs TEXT NOT NULL CHECK (json_valid(signatures_jcs) = 1),
    recorded_at_ms INTEGER NOT NULL,
    PRIMARY KEY (org_id, id),
    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, hitl_review_id) REFERENCES regcloud_hitl_review (org_id, id) ON DELETE RESTRICT
) STRICT;
CREATE TRIGGER IF NOT EXISTS trg_sqlite_worm_regcloud_tuf_ceremony_upd BEFORE UPDATE ON regcloud_tuf_ceremony BEGIN SELECT RAISE(ABORT, 'ERR_WORM_IMMUTABLE'); END;
CREATE TRIGGER IF NOT EXISTS trg_sqlite_worm_regcloud_tuf_ceremony_del BEFORE DELETE ON regcloud_tuf_ceremony BEGIN SELECT RAISE(ABORT, 'ERR_WORM_IMMUTABLE'); END;
