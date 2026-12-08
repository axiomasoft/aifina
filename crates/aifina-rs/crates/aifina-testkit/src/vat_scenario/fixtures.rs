//! Reproducible RU VAT 2026 TUF-delegated `.atcp` release builder, Dual-DB seeds, and P4.1 upgrade fixtures.

use std::io::{Cursor, Read, Write};
use std::path::PathBuf;

use aifina_core::{OrgId, TaxId, canonicalize_jcs_string};
use aifina_pack_ru_connector::{
    BUNDLED_MANIFEST_JCS, BUNDLED_MANIFEST_SIG, RU_PACK_PUBLISHER_PUBKEY_HEX, bundled_archive,
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use ed25519_dalek::SigningKey;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use zip::{CompressionMethod, ZipArchive, ZipWriter, write::SimpleFileOptions};

use crate::month_close_fixtures::seed_month_close_tax_pack_sql;
use crate::tax_bundle::{Release, envelope};

/// Seeded party, contract, and posted primary document IDs for RU VAT 2026 scenarios.
pub const BUYER_PARTY: &str = "pty_01J00000000000000000000421";
/// Seller party seeded for purchase book & OS/NMA scenarios.
pub const SELLER_PARTY: &str = "pty_01J00000000000000000000422";
/// Contract seeded for `BUYER_PARTY`.
pub const BUYER_CONTRACT: &str = "cnt_01J00000000000000000000421";
/// Posted customer advance 2026 (12,200,000 -> VAT 2,200,000 at 22/122).
pub const DOC_ADV_2026: &str = "doc_01J00000000000000000000421";
/// Posted shipment 2026 (10,000,000 base -> VAT 2,200,000 at 22/100).
pub const DOC_SHP_2026: &str = "doc_01J00000000000000000000422";
/// Posted customer advance 2025 (2025-12-15, archival 20/120).
pub const DOC_ADV_2025: &str = "doc_01J00000000000000000000423";
/// Posted rate-topup 2026 (`ru.vat.22.rate_topup`).
pub const DOC_TOPUP_2026: &str = "doc_01J00000000000000000000424";
/// Posted archival 2025 UKD/return (20/100).
pub const DOC_UKD_2025: &str = "doc_01J00000000000000000000425";
/// Posted standard purchase 2026.
pub const DOC_PURCH_2026: &str = "doc_01J00000000000000000000426";
/// Posted OS/NMA purchase 2026 (`no_partial_split`).
pub const DOC_PURCH_OS: &str = "doc_01J00000000000000000000427";
/// Posted Scenario-1 2026 shipment.
pub const DOC_SHP_S1_2026: &str = "doc_01J00000000000000000000428";
/// Posted B2C retail summary 2026.
pub const DOC_B2C_2026: &str = "doc_01J00000000000000000000429";
/// Posted USD customer advance 2026 (122,000 USD -> VAT 22,000 USD).
pub const DOC_ADV_USD_2026: &str = "doc_01J0000000000000000000042A";

const PREDECESSOR_P41_SCHEMA_ZIP: &[u8] =
    include_bytes!("../../fixtures/predecessor_vat_schema.zip");
const PREDECESSOR_P41_ZIP_SHA256: &str =
    "79ca20acef92eb0f049029a38b9296df119ac02529b22da21e1273a3f73089a2";

/// Preserved P4.1 org ID for predecessor upgrade verification.
pub const P41_ORG_ID: &str = "org_01J00000000000000000000001";
/// Preserved P4.1 `tax_event.id`.
pub const P41_EVENT_ID: &str = "tax_01J0000000000000000000041E";
/// Preserved P4.1 counterparty ID.
pub const P41_PARTY_ID: &str = "pty_01J0000000000000000000041P";

/// Named query verifying preserved P4.1 `tax_event`, `tax_ledger_entry`, `tax_entry_tag`, and hashes.
pub const P41_TAX_EVIDENCE: &str = "\
SELECT e.id || '/' || e.filing_unit_id || '/' || e.pack_sha256 || '/' || e.rule_snapshot_hash \
  || '/' || CAST(l.base_amount_minor AS TEXT) || '/' || CAST(l.tax_amount_minor AS TEXT) || '/' || t.tag_code AS evidence \
FROM tax_event e JOIN tax_ledger_entry l ON l.org_id=e.org_id AND l.event_id=e.id \
JOIN tax_entry_tag t ON t.org_id=l.org_id AND t.ledger_entry_id=l.id \
WHERE e.id='tax_01J0000000000000000000041E' ORDER BY l.id, t.tag_code";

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

const SEED_DOCS: &str = "\
doc_01J00000000000000000000421|vat_advance_22|A-2026-1|2026-04-08|RUB|12200000|2200000
doc_01J00000000000000000000422|vat_shipment_22|S-2026-1|2026-04-20|RUB|10000000|2200000
doc_01J00000000000000000000423|vat_advance_20|A-2025-15|2025-12-15|RUB|12000000|2000000
doc_01J00000000000000000000424|vat_rate_topup_22|K-2026-10|2026-01-10|RUB|200000|200000
doc_01J00000000000000000000428|vat_shipment_22|S-2026-25|2026-01-25|RUB|10000000|2200000
doc_01J00000000000000000000425|vat_shipment_20|U-2025-18|2025-12-18|RUB|2000000|400000
doc_01J00000000000000000000429|vat_shipment_22|B2C-2026-1|2026-04-22|RUB|100000|22000
doc_01J00000000000000000000426|vat_purchase_22|P-2026-1|2026-03-31|RUB|10000000|2200000
doc_01J00000000000000000000427|vat_purchase_22|P-OS-1|2026-03-31|RUB|10000000|2200000
doc_01J0000000000000000000042A|vat_advance_22|A-USD-1|2026-04-08|USD|122000|22000";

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
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    for (rel, bytes) in bundled_archive(None).files {
        zip.start_file(rel, opts).map_err(|e| e.to_string())?;
        zip.write_all(&bytes).map_err(|e| e.to_string())?;
    }
    for (n, b) in [
        ("manifest.jcs.json", BUNDLED_MANIFEST_JCS.as_bytes()),
        ("manifest.jcs.sig", BUNDLED_MANIFEST_SIG),
    ] {
        zip.start_file(n, opts).map_err(|e| e.to_string())?;
        zip.write_all(b).map_err(|e| e.to_string())?;
    }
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
        |pk: String| json!({"keytype":"ed25519","scheme":"ed25519","keyval":{"public":pk}});
    let role = json!({"threshold":1,"keyids":["a"]});
    let root = envelope(
        json!({
            "_type":"root","version":1,"expires":ts(360)?,
            "keys":{"a":pub_obj(hex::encode(ks[0].verifying_key().to_bytes())),"b":pub_obj(hex::encode(ks[1].verifying_key().to_bytes())),"c":pub_obj(hex::encode(ks[2].verifying_key().to_bytes()))},
            "roles":{"root":{"threshold":2,"keyids":["a","b","c"]},"timestamp":role,"snapshot":role,"targets":role}
        }),
        &[("a", &ks[0]), ("b", &ks[1])],
    )?;
    let target = "packs/ru/pack.ru.vat.2026.atcp";
    let del_raw = envelope(
        json!({"_type":"targets","version":1,"expires":ts(89)?,"targets":{target:{"length":archive.len(),"hashes":{"sha256":digest}}}}),
        &[("ru-delegation-ops", &ks[3])],
    )?;
    let targets = envelope(
        json!({
            "_type":"targets","version":1,"expires":ts(89)?,"targets":{},
            "delegations":{"keys":{"ru-pack-publisher":pub_obj(RU_PACK_PUBLISHER_PUBKEY_HEX.to_owned()),"ru-delegation-ops":pub_obj(hex::encode(ks[3].verifying_key().to_bytes()))},
            "roles":[{"name":"ru-publisher","paths":["packs/ru/*"],"threshold":1,"keyids":["ru-pack-publisher","ru-delegation-ops"]}]}
        }),
        &s,
    )?;
    let snapshot = envelope(
        json!({"_type":"snapshot","version":1,"expires":ts(13)?,"meta":{"targets.json":link(&targets,1),"ru-publisher.json":link(&del_raw,1)}}),
        &s,
    )?;
    let timestamp = envelope(
        json!({"_type":"timestamp","version":1,"expires":ts(2)?,"meta":{"snapshot.json":link(&snapshot,1)}}),
        &s,
    )?;
    let export = envelope(json!({"exportedAtUtc":ts(0)?,"targetSha256":digest}), &s)?;
    Ok(Release {
        request: json!({"target":target,"archive":STANDARD.encode(&archive),"module":STANDARD.encode(&wasm),"metadata":{"roots":[],"timestamp":timestamp,"snapshot":snapshot,"targets":targets,"delegated":["ru-publisher",del_raw],"export":export}}),
        root,
        digest,
        version: "2026.2.0".into(),
    })
}

/// Idempotent seed for RU jurisdiction, parties, contract, USD FX pin, posted docs, and TUF root.
pub fn seed_ru_vat_sql(org: &OrgId, rel: &Release, postgres: bool) -> Result<String, String> {
    let (bt, bf) = if postgres {
        ("TRUE", "FALSE")
    } else {
        ("1", "0")
    };
    let meta = canonicalize_jcs_string(&json!({"trustedRootJcs": rel.root}))
        .map_err(|e| e.to_string())?
        .replace('\'', "''");
    let (pkg_id, dig) = (TaxId::generate(), "b".repeat(64));
    let mut sql = format!(
        "UPDATE core_organization SET country_jurisdiction_id='RU',functional_currency='RUB',settings='{{}}' WHERE id='{org}';
INSERT INTO tax_jurisdiction(id,iso_code,level,name,currency_code,valid_from) VALUES('tax_01J00000000000000000000420','RU','COUNTRY','RU','RUB','2020-01-01') ON CONFLICT(id) DO NOTHING;
INSERT INTO ref_currency(id,code,numeric_code,minor_exponent,rounding_mode_amount,rounding_mode_price,created_at) VALUES('cur_01J00000000000000000000840','USD','840',2,'HALF_UP','HALF_UP',1) ON CONFLICT(code) DO NOTHING;
INSERT INTO regc_package(id,created_at,version,channel,scope,content_schema_version,signature_meta,manifest_hash,pack_kind) \
 SELECT '{pkg_id}',1000,'{}','stable','global',2,'{meta}','{}','federal_base' WHERE NOT EXISTS (SELECT 1 FROM regc_package WHERE manifest_hash='{}');
{}
INSERT INTO party_party(id,org_id,created_at,kind,name,name_sort_key,ext,is_active,is_folder,hierarchy_path) VALUES('{BUYER_PARTY}','{org}',1000,'legal_entity','Buyer LLC','Buyer LLC','{{}}',{bt},{bf},'/') ON CONFLICT(org_id,id) DO NOTHING;
INSERT INTO party_party(id,org_id,created_at,kind,name,name_sort_key,ext,is_active,is_folder,hierarchy_path) VALUES('{SELLER_PARTY}','{org}',1000,'legal_entity','Seller IP','Seller IP','{{}}',{bt},{bf},'/') ON CONFLICT(org_id,id) DO NOTHING;
INSERT INTO cat_contract(id,org_id,created_at,party_id,contract_number,contract_date,currency,is_active) VALUES('{BUYER_CONTRACT}','{org}',1000,'{BUYER_PARTY}','BUY-2025/01','2025-10-01','RUB',{bt}) ON CONFLICT(org_id,id) DO NOTHING;
INSERT INTO fin_account(id,org_id,code,book_scope,created_at,kind,currency,opened_on) VALUES('acc_01J00000000000000000000428','{org}','FX.SPOT','MGMT',1000,'active','RUB','2024-01-01') ON CONFLICT(org_id,id) DO NOTHING;
INSERT INTO fin_account_version(id,org_id,account_id,code,created_at,account_class,account_kind,is_postable,is_tax_tracked_nu,name_i18n,parent_path,valid_from,recorded_at) VALUES('acv_01J00000000000000000000428','{org}','acc_01J00000000000000000000428','FX.SPOT',1000,'balance','active',{bt},{bf},'{{}}','/','2024-01-01',1000) ON CONFLICT(org_id,id) DO NOTHING;
INSERT INTO fin_fx_revaluation(id,org_id,book_code,reval_trigger,eval_date,source_id,account_version_id,rate_ref,rate_date,currency,functional_currency,foreign_amount_minor,prev_rate_nano,new_rate_nano,unit_scale,prev_bu_base_minor,new_bu_base_minor,delta_bu_minor,prev_nu_base_minor,new_nu_base_minor,delta_nu_base_minor,settled_nu_hist_minor,delta_nu_realized_minor,pack_sha256,rule_snapshot_hash,created_at_ms) \
 VALUES('fxr_01J00000000000000000000428','{org}','MGMT','ACCOUNT_OPERATION','2026-04-08','{DOC_ADV_USD_2026}','acv_01J00000000000000000000428','CBR:USD:2026-04-08','2026-04-08','USD','RUB',122000,90000000000,90000000000,1,10980000,10980000,0,10980000,10980000,0,0,0,'{dig}','{dig}',1000) ON CONFLICT(org_id,id) DO NOTHING;",
        rel.version, rel.digest, rel.digest, seed_month_close_tax_pack_sql()
    );
    for line in SEED_DOCS.lines() {
        let p: Vec<&str> = line.split('|').collect();
        sql.push_str(&format!(
            "INSERT INTO doc_header(id,org_id,created_at,doc_type,number,doc_date,economic_date,status,currency,total_minor,total_tax_minor,origin,ext,posted_at,posted_by,draft_revision) \
             VALUES('{}','{org}',1000,'{}','{}',1000,'{}','POSTED','{}',{},{},'manual','{{}}',1000,'operator',1) ON CONFLICT(org_id,id) DO NOTHING;",
            p[0], p[1], p[2], p[3], p[4], p[5], p[6]
        ));
    }
    Ok(sql)
}

/// SQL sealing a VAT period in both `tax_period_lock` and `fin_tax_period_lock` (Dual-DB compatible).
#[must_use]
pub fn seal_vat_period_lock_sql(org: &str, fu: &str, period: &str) -> String {
    format!(
        "UPDATE tax_period_lock SET lock_status='FILED_LOCKED', locked_at_ms=2000 \
          WHERE org_id='{org}' AND filing_unit_id='{fu}' AND reporting_period='{period}';
         UPDATE fin_tax_period_lock SET lock_status='DECLARATION_FILED', lock_epoch=lock_epoch+1, filing_unit_id='{fu}', \
          pack_sha256=(SELECT pack_sha256 FROM tax_period_lock WHERE org_id='{org}' AND filing_unit_id='{fu}' AND reporting_period='{period}'), \
          rule_snapshot_hash=(SELECT rule_snapshot_hash FROM tax_period_lock WHERE org_id='{org}' AND filing_unit_id='{fu}' AND reporting_period='{period}') \
          WHERE org_id='{org}' AND tax_regime='VAT' AND period_id='{period}' AND lock_status='OPEN';"
    )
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
         FOR EACH ROW WHEN NEW.allocation_key = '__INJECT_ROLLBACK__' BEGIN SELECT RAISE(ABORT, 'injected ru_vat rollback'); END;"
    }
}

/// Loads the immutable frozen P4.1 predecessor schema (`70191fa`, 0 `ru_vat_*` tables) after SHA-256 verification.
pub fn predecessor_p41_schema(postgres: bool) -> Result<(String, String), String> {
    if sha(PREDECESSOR_P41_SCHEMA_ZIP) != PREDECESSOR_P41_ZIP_SHA256 {
        return Err("immutable P4.1 predecessor schema fixture digest mismatch".into());
    }
    let mut zip =
        ZipArchive::new(Cursor::new(PREDECESSOR_P41_SCHEMA_ZIP)).map_err(|e| e.to_string())?;
    let mut sql = String::new();
    zip.by_name(if postgres { "pg.sql" } else { "sqlite.sql" })
        .map_err(|e| e.to_string())?
        .read_to_string(&mut sql)
        .map_err(|e| e.to_string())?;
    assert!(
        !sql.contains("ru_vat_invoice"),
        "frozen P4.1 DDL must not contain ru_vat tables"
    );
    if postgres {
        return Ok((sql, String::new()));
    }
    let i1 = sql
        .find("DROP INDEX IF EXISTS ext_identity_link_uq;")
        .ok_or("missing split mark")?;
    let i2 = sql
        .find("CREATE TRIGGER IF NOT EXISTS trg_tax_ledger_block_locked")
        .ok_or("missing tax mark")?;
    let mut base = sql[..i1].replace("PRAGMA foreign_keys = ON;", "");
    base.push_str(&sql[i2..]);
    let (mut guards, mut skip) = (String::with_capacity(i2 - i1), false);
    for line in sql[i1..i2].lines() {
        let t = line.trim();
        if t.starts_with("DROP TRIGGER IF EXISTS ")
            && [
                "journal_consume_ceiling",
                "trg_sqlite_fin_",
                "trg_sqlite_worm_fin_fx_",
            ]
            .iter()
            .any(|k| t.contains(k))
        {
            continue;
        }
        if t.starts_with("CREATE TRIGGER IF NOT EXISTS journal_consume_ceiling ") {
            skip = true;
            continue;
        }
        if skip {
            skip = t != "END;";
            continue;
        }
        guards.push_str(
            &if t.starts_with("CREATE TRIGGER trg_sqlite_worm_fin_fx_revaluation_") {
                line.replace("CREATE TRIGGER ", "CREATE TRIGGER IF NOT EXISTS ")
            } else {
                line.to_owned()
            },
        );
        guards.push('\n');
    }
    Ok((base, guards))
}

/// Seeds genuine P4.1 `tax_event` + `tax_ledger_entry` + `tax_entry_tag` history on `P41_ORG_ID`.
#[must_use]
pub fn seed_p41_tax_event_history_sql(postgres: bool) -> String {
    let (bt, bf, blob) = if postgres {
        ("TRUE", "FALSE", "E'\\\\x00'")
    } else {
        ("1", "0", "X'00'")
    };
    let (h1, h2) = ("1".repeat(64), "2".repeat(64));
    format!(
        "INSERT INTO party_party(id,org_id,created_at,kind,name,name_sort_key,ext,is_active,is_folder,hierarchy_path) VALUES('{P41_PARTY_ID}','{P41_ORG_ID}',1000,'legal_entity','P41 Party','P41 Party','{{}}',{bt},{bf},'/') ON CONFLICT(org_id,id) DO NOTHING;
INSERT INTO tax_jurisdiction(id,iso_code,level,name,currency_code,valid_from) VALUES('tax_01J0000000000000000000041J','RU','COUNTRY','RU','RUB','2020-01-01') ON CONFLICT(id) DO NOTHING;
INSERT INTO regc_package(id,created_at,version,channel,scope,content_schema_version,signature_meta,manifest_hash,pack_kind) VALUES('pkg_01J0000000000000000000041P',1000,'2025.1.0','stable','global',2,'{{}}','{h1}','federal_base') ON CONFLICT(id) DO NOTHING;
INSERT INTO tax_pack_install(id,tenant_id,org_id,pack_code,jurisdiction_id,semver,content_sha256,signature_ed25519,status,installed_at_ms,package_id,manifest_jcs,pack_data_jcs,pack_bytes,trust_state_jcs) VALUES('tax_01J00000000000000000000411','ten_01J00000000000000000000001','{P41_ORG_ID}','pack.ru.vat.2025','tax_01J0000000000000000000041J','2025.1.0','{h1}','00','ACTIVE',1000,'pkg_01J0000000000000000000041P','{{}}','{{}}',{blob},'{{}}') ON CONFLICT(org_id,id) DO NOTHING;
INSERT INTO tax_regime(id,org_id,created_at,code,name_i18n,payer_kinds,compatible_with,pack_install_id,jurisdiction_id,name,tax_family,accounting_basis,deduction_mode,filing_cadence,valid_from,recorded_at_ms,config_json) VALUES('tax_01J0000000000000000000041R','{P41_ORG_ID}',1000,'ru_osno_20','{{}}','[]','[]','tax_01J00000000000000000000411','tax_01J0000000000000000000041J','OSNO','INDIRECT_VAT_GST','ACCRUAL','FULL_CREDIT','QUARTERLY','2025-01-01',1000,'{{}}') ON CONFLICT(id) DO NOTHING;
INSERT INTO tax_filing_unit(id,tenant_id,org_id,jurisdiction_id,regime_id,reporting_currency,reporting_exponent,coa_profile_ref,effective_from,recorded_at_ms) VALUES('tax_01J00000000000000000000412','ten_01J00000000000000000000001','{P41_ORG_ID}','tax_01J0000000000000000000041J','tax_01J0000000000000000000041R','RUB',2,'rsbu_94n','2025-01-01',1000) ON CONFLICT(org_id,id) DO NOTHING;
INSERT INTO tax_period_lock(id,org_id,filing_unit_id,reporting_period,period_start,period_end,lock_status,pack_sha256,rule_snapshot_hash) VALUES('tax_01J00000000000000000000413','{P41_ORG_ID}','tax_01J00000000000000000000412','2025-Q4','2025-10-01','2025-12-31','OPEN','{h1}','{h2}') ON CONFLICT(org_id,id) DO NOTHING;
INSERT INTO tax_event(id,tenant_id,org_id,filing_unit_id,idempotency_key,source_doc_type,source_doc_id,event_status,economic_date,tax_point_date,reporting_period,recorded_at_ms,pack_semver,pack_sha256,rule_snapshot_hash,currency_code,currency_exponent,fx_rate_num,fx_rate_den,supply_jurisdiction_id,taxability_reason,reporting_basis_minor,context_snapshot_jcs) VALUES('{P41_EVENT_ID}','ten_01J00000000000000000000001','{P41_ORG_ID}','tax_01J00000000000000000000412','p41-hist-ev-1','vat_shipment_20','doc_01J0000000000000000000041D','COMMITTED','2025-12-20','2025-12-20','2025-Q4',1000,'2025.1.0','{h1}','{h2}','RUB',2,1,1,'tax_01J0000000000000000000041J','TAXABLE',1000000,'{{}}') ON CONFLICT(org_id,id) DO NOTHING;
INSERT INTO tax_ledger_entry(id,org_id,event_id,filing_unit_id,jurisdiction_id,entry_kind,sign,base_amount_minor,tax_amount_minor,reporting_base_minor,reporting_tax_minor,currency_code,reporting_currency,gl_account_code,tax_point_date,reporting_period,recorded_at_ms,metadata_json) VALUES('tax_01J0000000000000000000041G','{P41_ORG_ID}','{P41_EVENT_ID}','tax_01J00000000000000000000412','tax_01J0000000000000000000041J','TAX_OUTPUT',1,1000000,200000,1000000,200000,'RUB','RUB','68.02','2025-12-20','2025-Q4',1000,'{{}}') ON CONFLICT(org_id,id) DO NOTHING;
INSERT INTO tax_entry_tag(org_id,ledger_entry_id,tag_code,tag_sign) VALUES('{P41_ORG_ID}','tax_01J0000000000000000000041G','RU:VAT:S3:L010:TAX',1) ON CONFLICT(ledger_entry_id,tag_code) DO NOTHING;"
    )
}
