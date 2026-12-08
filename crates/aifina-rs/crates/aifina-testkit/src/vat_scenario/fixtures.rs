//! Reproducible RU VAT 2026 TUF-delegated `.atcp` release builder, Dual-DB seeds, and P4.1 upgrade fixtures.

use std::io::{Cursor, Write};
use std::path::PathBuf;

use aifina_core::{OrgId, TaxId, canonicalize_jcs_string};
use aifina_pack_ru_connector::{
    BUNDLED_MANIFEST_JCS, BUNDLED_MANIFEST_SIG, RU_PACK_PUBLISHER_PUBKEY_HEX, bundled_archive,
};
use aifina_schema_gen::{DualDbDdlCompiler, baseline_table_specs, ru_vat_tables};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use ed25519_dalek::SigningKey;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

use crate::month_close_fixtures::seed_month_close_tax_pack_sql;
use crate::tax_bundle::{Release, envelope};

/// Buyer party seeded for E2E-07 & transition scenarios.
pub const BUYER_PARTY: &str = "pty_01J00000000000000000000421";
/// Seller party seeded for purchase book & OS/NMA scenarios.
pub const SELLER_PARTY: &str = "pty_01J00000000000000000000422";
/// Posted customer advance 2026 (12,200,000 -> VAT 2,200,000 at 22/122).
pub const DOC_ADV_2026: &str = "doc_01J00000000000000000000421";
/// Posted shipment 2026 (10,000,000 base -> VAT 2,200,000 at 22/100).
pub const DOC_SHP_2026: &str = "doc_01J00000000000000000000422";
/// Posted customer advance 2025 (12,000,000 -> archival VAT 2,000,000 at 20/120).
pub const DOC_ADV_2025: &str = "doc_01J00000000000000000000423";
/// Posted rate-topup 2026 (base 10,000,000 -> 22%).
pub const DOC_TOPUP_2026: &str = "doc_01J00000000000000000000424";
/// Posted archival 2025 UKD/return (2,000,000 -> archival VAT 400,000 at 20/100).
pub const DOC_UKD_2025: &str = "doc_01J00000000000000000000425";
/// Posted standard purchase 2026 (10,000,000 -> VAT 2,200,000).
pub const DOC_PURCH_2026: &str = "doc_01J00000000000000000000426";
/// Posted OS/NMA purchase 2026 (10,000,000 -> VAT 2,200,000, no_partial_split = true).
pub const DOC_PURCH_OS: &str = "doc_01J00000000000000000000427";

fn sha(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn link(raw: &str, version: u32) -> Value {
    json!({"version":version,"length":raw.len(),"hashes":{"sha256":sha(raw.as_bytes())}})
}

/// Resolves the compiled `wasm32-wasip2` release component `aifina_pack_ru_wasm.wasm`.
pub fn resolve_ru_wasm_bytes() -> Result<Vec<u8>, String> {
    let path = if let Ok(p) = std::env::var("AIFINA_RU_VAT_COMPONENT")
        && !p.is_empty()
    {
        PathBuf::from(p)
    } else if let Ok(target) = std::env::var("CARGO_TARGET_DIR") {
        PathBuf::from(target).join("wasm32-wasip2/release/aifina_pack_ru_wasm.wasm")
    } else {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/wasm32-wasip2/release/aifina_pack_ru_wasm.wasm")
    };
    std::fs::read(&path).map_err(|e| format!("failed to read RU WASM `{}`: {e}", path.display()))
}

/// Packages the real bundled `packs/ru/atcp/` files + untouched `manifest.jcs.{json,sig}` under
/// a genuine TUF 2-of-3 root delegating `packs/ru/*` to `RU_PACK_PUBLISHER_PUBKEY_HEX`.
pub fn build_ru_vat_release(at_sec: i64) -> Result<Release, String> {
    let wasm = resolve_ru_wasm_bytes()?;
    let archive_src = bundled_archive(None);
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    for (rel, bytes) in &archive_src.files {
        zip.start_file(rel, opts).map_err(|e| e.to_string())?;
        zip.write_all(bytes).map_err(|e| e.to_string())?;
    }
    zip.start_file("manifest.jcs.json", opts)
        .map_err(|e| e.to_string())?;
    zip.write_all(BUNDLED_MANIFEST_JCS.as_bytes())
        .map_err(|e| e.to_string())?;
    zip.start_file("manifest.jcs.sig", opts)
        .map_err(|e| e.to_string())?;
    zip.write_all(BUNDLED_MANIFEST_SIG)
        .map_err(|e| e.to_string())?;
    let archive = zip.finish().map_err(|e| e.to_string())?.into_inner();
    let digest = sha(&archive);

    let ks = [21_u8, 22, 23, 24].map(|b| SigningKey::from_bytes(&[b; 32]));
    let s = [("a", &ks[0])];
    let ts = |d: i64| {
        jiff::Timestamp::from_second(at_sec + d * 86_400)
            .map(|t| t.to_string())
            .map_err(|e| e.to_string())
    };
    let pub_obj =
        |hex_pk: String| json!({"keytype":"ed25519","scheme":"ed25519","keyval":{"public":hex_pk}});
    let root_keys = json!({
        "a": pub_obj(hex::encode(ks[0].verifying_key().to_bytes())),
        "b": pub_obj(hex::encode(ks[1].verifying_key().to_bytes())),
        "c": pub_obj(hex::encode(ks[2].verifying_key().to_bytes())),
    });
    let role = json!({"threshold":1,"keyids":["a"]});
    let root_v = json!({
        "_type":"root","version":1,"expires":ts(360)?,"keys":root_keys,
        "roles":{"root":{"threshold":2,"keyids":["a","b","c"]},"timestamp":role,"snapshot":role,"targets":role}
    });
    let root = envelope(root_v, &[("a", &ks[0]), ("b", &ks[1])])?;

    let target = "packs/ru/pack.ru.vat.2026.atcp";
    let del_keys = json!({
        "ru-pack-publisher": pub_obj(RU_PACK_PUBLISHER_PUBKEY_HEX.to_owned()),
        "ru-delegation-ops": pub_obj(hex::encode(ks[3].verifying_key().to_bytes())),
    });
    let del_v = json!({
        "_type":"targets","version":1,"expires":ts(89)?,
        "targets":{target:{"length":archive.len(),"hashes":{"sha256":digest}}}
    });
    let del_raw = envelope(del_v, &[("ru-delegation-ops", &ks[3])])?;
    let tgt_v = json!({
        "_type":"targets","version":1,"expires":ts(89)?,"targets":{},
        "delegations":{
            "keys":del_keys,
            "roles":[{
                "name":"ru-publisher",
                "paths":["packs/ru/*"],
                "threshold":1,
                "keyids":["ru-pack-publisher","ru-delegation-ops"]
            }]
        }
    });
    let targets = envelope(tgt_v, &s)?;
    let sn_v = json!({
        "_type":"snapshot","version":1,"expires":ts(13)?,
        "meta":{"targets.json":link(&targets,1),"ru-publisher.json":link(&del_raw,1)}
    });
    let snapshot = envelope(sn_v, &s)?;
    let ts_v = json!({"_type":"timestamp","version":1,"expires":ts(2)?,"meta":{"snapshot.json":link(&snapshot,1)}});
    let timestamp = envelope(ts_v, &s)?;
    let export = envelope(json!({"exportedAtUtc":ts(0)?,"targetSha256":digest}), &s)?;
    let request = json!({
        "target": target,
        "archive": STANDARD.encode(&archive),
        "module": STANDARD.encode(&wasm),
        "metadata": {
            "roots": [],
            "timestamp": timestamp,
            "snapshot": snapshot,
            "targets": targets,
            "delegated": ["ru-publisher", del_raw],
            "export": export
        }
    });
    Ok(Release {
        request,
        root,
        digest,
        version: "2026.2.0".to_owned(),
    })
}

/// Idempotent seed for RU jurisdiction, parties, documents, sealed journal entries, and TUF root.
pub fn seed_ru_vat_sql(org: &OrgId, rel: &Release, postgres: bool) -> Result<String, String> {
    let (bt, bf) = if postgres {
        ("TRUE", "FALSE")
    } else {
        ("1", "0")
    };
    let mut sql = format!(
        "UPDATE core_organization SET country_jurisdiction_id='RU',functional_currency='RUB',settings='{{}}' WHERE id='{org}';
INSERT INTO tax_jurisdiction(id,iso_code,level,name,currency_code,valid_from) VALUES('tax_01J00000000000000000000420','RU','COUNTRY','RU','RUB','2020-01-01') ON CONFLICT(id) DO NOTHING;"
    );
    let meta = canonicalize_jcs_string(&json!({"trustedRootJcs": rel.root}))
        .map_err(|e| e.to_string())?
        .replace('\'', "''");
    let pkg_id = TaxId::generate();
    sql.push_str(&format!(
        "INSERT INTO regc_package(id,created_at,version,channel,scope,content_schema_version,signature_meta,manifest_hash,pack_kind) \
         SELECT '{pkg_id}',1000,'{}','stable','global',2,'{meta}','{}','federal_base' \
         WHERE NOT EXISTS (SELECT 1 FROM regc_package WHERE manifest_hash='{}');",
        rel.version, rel.digest, rel.digest
    ));
    sql.push_str(&seed_month_close_tax_pack_sql());
    for (pid, name) in [(BUYER_PARTY, "Buyer LLC"), (SELLER_PARTY, "Seller IP")] {
        sql.push_str(&format!(
            "INSERT INTO party_party(id,org_id,created_at,kind,name,name_sort_key,ext,is_active,is_folder,hierarchy_path) \
             VALUES('{pid}','{org}',1000,'legal_entity','{name}','{name}','{{}}',{bt},{bf},'/') ON CONFLICT(org_id,id) DO NOTHING;"
        ));
    }
    for (id, kind, num, date, tot, tax) in [
        (
            DOC_ADV_2026,
            "vat_advance_22",
            "A-2026-1",
            "2026-04-08",
            12_200_000,
            2_200_000,
        ),
        (
            DOC_SHP_2026,
            "vat_shipment_22",
            "S-2026-1",
            "2026-04-20",
            10_000_000,
            2_200_000,
        ),
        (
            DOC_ADV_2025,
            "vat_advance_22",
            "A-2025-15",
            "2026-01-02",
            12_200_000,
            2_200_000,
        ),
        (
            DOC_TOPUP_2026,
            "vat_shipment_22",
            "K-2026-10",
            "2026-01-10",
            10_000_000,
            2_200_000,
        ),
        (
            DOC_UKD_2025,
            "vat_shipment_22",
            "U-2025-18",
            "2026-02-05",
            2_000_000,
            440_000,
        ),
        (
            DOC_PURCH_2026,
            "vat_shipment_22",
            "P-2026-1",
            "2026-03-31",
            10_000_000,
            2_200_000,
        ),
        (
            DOC_PURCH_OS,
            "vat_shipment_22",
            "P-OS-1",
            "2026-03-31",
            10_000_000,
            2_200_000,
        ),
    ] {
        sql.push_str(&format!(
            "INSERT INTO doc_header(id,org_id,created_at,doc_type,number,doc_date,economic_date,status,currency,total_minor,total_tax_minor,origin,ext,posted_at,posted_by,draft_revision) \
             VALUES('{id}','{org}',1000,'{kind}','{num}',1000,'{date}','POSTED','RUB',{tot},{tax},'manual','{{}}',1000,'operator',1) ON CONFLICT(org_id,id) DO NOTHING;"
        ));
    }
    Ok(sql)
}

/// Trigger injecting a post-cap failure on `ru_vat_purchase_book` to verify full atomic rollback.
#[must_use]
pub fn rollback_injection_trigger_sql(postgres: bool) -> &'static str {
    if postgres {
        "CREATE OR REPLACE FUNCTION axioma.fn_test_ru_vat_inject_fail() RETURNS trigger LANGUAGE plpgsql AS $$ \
         BEGIN IF NEW.allocation_key = '__INJECT_ROLLBACK__' THEN RAISE EXCEPTION 'injected ru_vat rollback'; END IF; RETURN NEW; END; $$; \
         DROP TRIGGER IF EXISTS trg_test_ru_vat_inject_fail ON public.ru_vat_purchase_book; \
         CREATE TRIGGER trg_test_ru_vat_inject_fail BEFORE INSERT ON public.ru_vat_purchase_book \
         FOR EACH ROW EXECUTE FUNCTION axioma.fn_test_ru_vat_inject_fail();"
    } else {
        "CREATE TRIGGER IF NOT EXISTS trg_test_ru_vat_inject_fail BEFORE INSERT ON ru_vat_purchase_book \
         FOR EACH ROW WHEN NEW.allocation_key = '__INJECT_ROLLBACK__' \
         BEGIN SELECT RAISE(ABORT, 'injected ru_vat rollback'); END;"
    }
}

/// Compiles the genuine predecessor tax schema (excluding the 7 `ru_vat_*` tables) for upgrade tests.
pub fn predecessor_tax_schema(postgres: bool) -> Result<String, String> {
    let mut ddl = String::new();
    for table in baseline_table_specs() {
        if ru_vat_tables::is_ru_vat_table(table.name) {
            continue;
        }
        let sql = if postgres {
            DualDbDdlCompiler::compile_pg19(&table)
        } else {
            DualDbDdlCompiler::compile_sqlite_strict(&table)
        }
        .map_err(|e| e.to_string())?;
        ddl.push_str(&sql);
    }
    Ok(ddl)
}

/// All 7 `ru_vat_*` operational table names.
pub const RU_VAT_TABLES_7: [&str; 7] = [
    "ru_vat_invoice",
    "ru_vat_purchase_book",
    "ru_vat_sales_book",
    "ru_vat_book_line_rate",
    "ru_vat_deduction_cap",
    "ru_vat_advance_ledger",
    "ru_vat_separate_prop",
];
