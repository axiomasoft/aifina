INSERT INTO fin_coa_profile
    (org_id, profile_id, book_scope, profile_version, profile_sha256, installed_at, updated_at)
VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
ON CONFLICT (org_id, profile_id) DO UPDATE SET
    book_scope = excluded.book_scope,
    profile_version = excluded.profile_version,
    profile_sha256 = excluded.profile_sha256,
    updated_at = excluded.updated_at;
