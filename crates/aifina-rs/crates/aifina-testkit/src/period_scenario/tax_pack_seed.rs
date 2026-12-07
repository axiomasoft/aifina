//! Deterministic SQL fixtures seeding verified `regc_package` and historical `tax_rule` slices
//! (20/100 -> 25/100 profit tax; 20/100 -> 22/100 VAT, all with explicit `HALF_UP` rounding).

/// Verified 64-hex test pack digest shared across `regc_package`, `org_setting`, and assertions.
pub const TEST_PACK_SHA256: &str =
    "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
/// Verified 64-hex rule snapshot digest for pinned organization policy.
pub const TEST_POLICY_SNAPSHOT_HASH: &str =
    "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

/// Idempotent SQL inserting the test `regc_package` and non-overlapping temporal `tax_rule` rows.
/// Compatible with both PostgreSQL 19 and SQLite 3.54+ STRICT.
#[must_use]
pub fn seed_tax_pack_sql() -> String {
    format!(
        "INSERT INTO regc_package(id,created_at,version,channel,scope,content_schema_version,signature_meta,manifest_hash,pack_kind)
         VALUES('pkg_01J00000000000000000000001',1700000000000,'2026.1','stable','statutory',2,'{{\"alg\":\"Ed25519\"}}','{TEST_PACK_SHA256}','tax_pack')
         ON CONFLICT(id) DO NOTHING;
         INSERT INTO tax_rule(id,created_at,valid_from,valid_to,recorded_at,superseded_by_id,superseded_at,rule_key,tax_code,regime_code,rule_kind,jurisdiction_id,applicability,date_basis,rate_num,rate_den,schedule_id,formula,rounding_mode,priority,legal_source_id,freeze_until,content_package_id)
         VALUES
           ('tax_01J00000000000000000000011',1700000000000,'2020-01-01','2025-01-01',1700000000000,NULL,NULL,'profit.rate.base','PROFIT_TAX','OSNO','rate','jur_01J00000000000000000000001','all','economic_date',20,100,NULL,NULL,'HALF_UP',100,'src_01J00000000000000000000001',NULL,'pkg_01J00000000000000000000001'),
           ('tax_01J00000000000000000000012',1700000000000,'2025-01-01',NULL,1700000000000,NULL,NULL,'profit.rate.base','PROFIT_TAX','OSNO','rate','jur_01J00000000000000000000001','all','economic_date',25,100,NULL,NULL,'HALF_UP',100,'src_01J00000000000000000000002',NULL,'pkg_01J00000000000000000000001'),
           ('tax_01J00000000000000000000021',1700000000000,'2020-01-01','2026-01-01',1700000000000,NULL,NULL,'vat.rate.standard','VAT','OSNO','rate','jur_01J00000000000000000000001','all','economic_date',20,100,NULL,NULL,'HALF_UP',100,'src_01J00000000000000000000003',NULL,'pkg_01J00000000000000000000001'),
           ('tax_01J00000000000000000000022',1700000000000,'2026-01-01',NULL,1700000000000,NULL,NULL,'vat.rate.standard','VAT','OSNO','rate','jur_01J00000000000000000000001','all','economic_date',22,100,NULL,NULL,'HALF_UP',100,'src_01J00000000000000000000004',NULL,'pkg_01J00000000000000000000001')
         ON CONFLICT(id) DO NOTHING;"
    )
}
