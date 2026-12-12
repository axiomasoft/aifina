//! Reproducible RU VAT 2026 TUF-delegated `.atcp` release builder, Dual-DB seeds, and P4.1 upgrade fixtures.

#[cfg(feature = "ru-harness")]
use std::io::Write;
use std::io::{Cursor, Read};
use std::path::PathBuf;

use aifina_core::{OrgId, TaxId, canonicalize_jcs_string};
#[cfg(feature = "ru-harness")]
use aifina_pack_ru_pack_builder::release_candidate::prepare_release;
#[cfg(feature = "ru-harness")]
use base64::{Engine as _, engine::general_purpose::STANDARD};
#[cfg(feature = "ru-harness")]
use ed25519_dalek::{Signer, SigningKey};
#[cfg(feature = "ru-harness")]
use serde_json::Value;
use serde_json::json;
use sha2::{Digest, Sha256};
use zip::ZipArchive;
#[cfg(feature = "ru-harness")]
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

use crate::tax_bundle::Release;
#[cfg(feature = "ru-harness")]
use crate::tax_bundle::envelope;

/// Seeded party, contract, and posted primary document IDs for RU VAT 2026 scenarios.
pub const BUYER_PARTY: &str = "pty_01J00000000000000000000421";
/// Seller party seeded for purchase book & OS/NMA scenarios.
pub const SELLER_PARTY: &str = "pty_01J00000000000000000000422";
pub(super) const RECLASS_CONTRACT: &str = "cnt_01J00000000000000000000432";
pub(super) const REWIND_CONTRACT: &str = "cnt_01J00000000000000000000431";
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
pub(super) const FX_SALE: &str = "doc_01J0000000000000000000042B";
pub(super) const FX_PURCHASE: &str = "doc_01J0000000000000000000042C";
pub(super) const REVERSAL_PURCHASE: &str = "doc_01J0000000000000000000042D";
pub(super) const HISTORIC_PURCHASE: &str = "doc_01J0000000000000000000042F";
pub(super) const OVERVALUED_PURCHASE: &str = "doc_01J0000000000000000000042E";

pub(super) const RECLASS_ADVANCE_A: &str = "doc_01J0000000000000000000045G";
pub(super) const RECLASS_ADVANCE_B: &str = "doc_01J0000000000000000000045H";
pub(super) const RECLASS_SHIPMENT: &str = "doc_01J0000000000000000000045J";
pub(super) const RECLASS_EARLIER: &str = "doc_01J0000000000000000000045K";
pub(super) const REWIND_ADVANCE_A: &str = "doc_01J0000000000000000000044G";
pub(super) const REWIND_ADVANCE_B: &str = "doc_01J0000000000000000000044H";
pub(super) const REWIND_SHIPMENT: &str = "doc_01J0000000000000000000044J";
pub(super) const REWIND_EARLIER: &str = "doc_01J0000000000000000000044K";
pub(super) const FX_ADVANCE_A: &str = "doc_01J0000000000000000000042G";
pub(super) const FX_ADVANCE_B: &str = "doc_01J0000000000000000000042H";
pub(super) const FX_SHIPMENT_B: &str = "doc_01J0000000000000000000043B";
pub(super) const FX_SHIPMENT_C: &str = "doc_01J0000000000000000000043C";
pub(super) const FX_SHIPMENT: &str = "doc_01J0000000000000000000042J";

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

/// Tenant-scoped purchase-history lookups shared by the fresh and upgrade planner checks.
pub const PURCHASE_LOOKUPS_SQL: &str = "SELECT EXISTS(SELECT 1 FROM ru_vat_purchase_book other
    WHERE other.org_id=b.org_id AND other.source_entry_id=b.source_entry_id AND other.id<>b.id)
    FROM ru_vat_purchase_book b WHERE b.org_id=$1 AND b.vat_invoice_id=$2";
/// Invoice lookup and sealed source reuse lookup, respectively.
pub const PURCHASE_LOOKUP_INDEXES: [&str; 2] = [
    "ru_vat_purchase_book_invoice_idx",
    "ru_vat_purchase_book_source_idx",
];

/// Named query verifying preserved P4.1 `tax_event`, `tax_ledger_entry`, `tax_entry_tag`, and hashes.
pub const P41_TAX_EVIDENCE: &str = "\
SELECT e.id || '/' || e.filing_unit_id || '/' || e.pack_sha256 || '/' || e.rule_snapshot_hash \
  || '/' || CAST(l.base_amount_minor AS TEXT) || '/' || CAST(l.tax_amount_minor AS TEXT) || '/' || t.tag_code AS evidence \
FROM tax_event e JOIN tax_ledger_entry l ON l.org_id=e.org_id AND l.event_id=e.id \
JOIN tax_entry_tag t ON t.org_id=l.org_id AND t.ledger_entry_id=l.id \
WHERE e.id='tax_01J0000000000000000000041E' ORDER BY l.id, t.tag_code";

/// Historical Stage 6V row, including its original run, election, amounts and sealed posting.
pub const P41_VAT_SNAPSHOT_EVIDENCE: &str = "\
SELECT s.id || '/' || r.id || '/' || r.input_fingerprint || '/' || s.vat_period || '/'
    || CAST(s.exempt_cost_share_ppm AS TEXT) || '/' || CAST(s.barrier_5pct_passed AS TEXT) || '/'
    || CAST(s.deductible_6802_minor AS TEXT) || '/' || CAST(s.capitalized_cost_minor AS TEXT) || '/' || h.entry_id AS evidence
FROM tax_vat_170_proportion_snap s JOIN fin_month_close_run r ON (r.org_id,r.id)=(s.org_id,s.close_run_id)
JOIN fin_entry_seal h ON (h.org_id,h.entry_id)=(s.org_id,s.posted_entry_id) ORDER BY s.org_id,s.id";

/// All `ru_vat_*` operational table names.
pub const RU_VAT_TABLES: [&str; 8] = [
    "ru_vat_invoice",
    "ru_vat_purchase_book",
    "ru_vat_sales_book",
    "ru_vat_book_line_rate",
    "ru_vat_deduction_cap",
    "ru_vat_advance_ledger",
    "ru_vat_advance_clear",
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
doc_01J0000000000000000000042R|vat_purchase_22|P-RETRY|2026-04-15|RUB|10000000|2200000
doc_01J00000000000000000000427|vat_purchase_22|P-OS-1|2026-03-31|RUB|10000000|2200000
doc_01J0000000000000000000042B|vat_advance_22|A-USD-GL|2026-04-12|USD|123|22
doc_01J0000000000000000000042C|vat_purchase_22|P-USD-1|2026-04-12|USD|127|28
doc_01J0000000000000000000042F|vat_purchase_22|P-USD-HIST|2026-04-12|USD|127|28
doc_01J0000000000000000000042E|vat_purchase_22|P-USD-OVER|2026-04-12|USD|127|28
doc_01J0000000000000000000042D|vat_purchase_22|P-USD-REV|2026-04-12|USD|127|28
doc_01J0000000000000000000042G|vat_advance_22|A-USD-2|2026-04-11|USD|123|22
doc_01J0000000000000000000042H|vat_advance_22|A-USD-3|2026-04-11|USD|123|22
doc_01J0000000000000000000042J|vat_shipment_22|S-FX-1|2026-04-20|RUB|4500|990
doc_01J0000000000000000000045G|vat_advance_22|A-RC-1|2026-04-11|USD|123|22
doc_01J0000000000000000000045H|vat_advance_22|A-RC-2|2026-04-21|USD|123|22
doc_01J0000000000000000000045J|vat_shipment_22|S-RC-1|2026-04-20|RUB|4500|990
doc_01J0000000000000000000045K|vat_shipment_22|S-RC-0|2026-04-19|RUB|9100|2002
doc_01J0000000000000000000044G|vat_advance_22|A-RW-1|2026-04-11|USD|123|22
doc_01J0000000000000000000044H|vat_advance_22|A-RW-2|2026-04-11|USD|123|22
doc_01J0000000000000000000044J|vat_shipment_22|S-RW-1|2026-04-20|RUB|4500|990
doc_01J0000000000000000000044K|vat_shipment_22|S-RW-0|2026-04-19|RUB|7600|1672
doc_01J0000000000000000000043B|vat_shipment_22|S-FX-2|2026-04-20|RUB|4500|990
doc_01J0000000000000000000043C|vat_shipment_22|S-FX-3|2026-04-20|RUB|4500|990
doc_01J0000000000000000000042A|vat_advance_22|A-USD-1|2026-04-08|USD|122000|22000";

fn sha(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

#[cfg(feature = "ru-harness")]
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

/// Signs a test prerelease of the bundled files and the locally compiled guest under a delegated test publisher.
#[cfg(feature = "ru-harness")]
pub fn build_ru_vat_release(at_sec: i64) -> Result<Release, String> {
    signed_release(at_sec, &[])
}

/// Sign the release candidate with the specified runtime form assets in its inventory.
#[cfg(feature = "ru-harness")]
pub fn signed_release(at_sec: i64, assets: &[&str]) -> Result<Release, String> {
    sign_with_rules(at_sec, assets, None)
}
#[cfg(feature = "ru-harness")]
pub(crate) fn sign_with_rules(
    at_sec: i64,
    assets: &[&str],
    rules: Option<Vec<u8>>,
) -> Result<Release, String> {
    sign_release(at_sec, assets, rules, "2026.9.1-test.1", 1, None)
}
/// Signs a later-effective RU VAT pack (`2026.9.2-test.2`, TUF v2) adding a `2026-07-01` rule.
#[cfg(feature = "ru-harness")]
pub fn build_ru_vat_later_pack(at_sec: i64) -> Result<Release, String> {
    let r = json!({"rule_code":"ru.vat.22.h2_overlay","valid_from":"2026-07-01","valid_to":null,"rate_num":10,"rate_den":100,"rounding_mode":"HALF_UP","condition_cel":"doc_type == 'vat_h2_overlay' && base_minor != 0","minimum":null,"maximum":null,"repartition":{"RU:VAT:S3:L010:TAX":1},"entry_kind":"TAX_OUTPUT","gl_role":"vat_payable","legal_source_ref":"NK_RF:art164:h2_overlay"});
    sign_release(at_sec, &[], None, "2026.9.2-test.2", 2, Some(r))
}
#[cfg(feature = "ru-harness")]
fn sign_release(
    at_sec: i64,
    assets: &[&str],
    rules: Option<Vec<u8>>,
    version: &str,
    v: u32,
    extra: Option<Value>,
) -> Result<Release, String> {
    let publisher = SigningKey::from_bytes(&[25; 32]);
    let mut release =
        prepare_release(version, resolve_ru_wasm_bytes()?).map_err(|e| e.to_string())?;
    let rules = if let Some(rule) = extra {
        let raw = release.files.get("rules/rules.json").ok_or("missing rules")?;
        let mut list: Vec<Value> = serde_json::from_slice(raw).map_err(|e| e.to_string())?;
        list.push(rule);
        Some(aifina_core::canonicalize_jcs_bytes(&list).map_err(|e| e.to_string())?)
    } else {
        rules
    };
    if !assets.is_empty() || rules.is_some() {
        if let Some(data) = rules {
            release.files.insert("rules/rules.json".into(), data);
        }
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../packs/ru/atcp");
        for &path in assets {
            let bytes = std::fs::read(root.join(path)).map_err(|e| e.to_string())?;
            release.files.insert(path.into(), bytes);
        }
        let mut manifest: Value =
            serde_json::from_slice(&release.manifest).map_err(|e| e.to_string())?;
        manifest["files"] = Value::Array(
            release
                .files
                .iter()
                .map(|(path, data)| json!({"path":path,"size_bytes":data.len(),"sha256":sha(data)}))
                .collect(),
        );
        release.manifest =
            aifina_core::canonicalize_jcs_bytes(&manifest).map_err(|e| e.to_string())?;
        release.parse().map_err(|e| e.to_string())?;
    }
    let wasm = release.module.ok_or("RU release has no companion")?;
    let signature = publisher.sign(&release.manifest).to_bytes();
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    for (rel, bytes) in release.files {
        zip.start_file(rel, opts).map_err(|e| e.to_string())?;
        zip.write_all(&bytes).map_err(|e| e.to_string())?;
    }
    for (n, b) in [
        ("manifest.jcs.json", release.manifest.as_slice()),
        ("manifest.jcs.sig", signature.as_slice()),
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
        json!({"_type":"targets","version":v,"expires":ts(89)?,"targets":{target:{"length":archive.len(),"hashes":{"sha256":digest}}}}),
        &[("ru-delegation-ops", &ks[3])],
    )?;
    let targets = envelope(
        json!({
            "_type":"targets","version":v,"expires":ts(89)?,"targets":{},
            "delegations":{"keys":{"ru-test-publisher":pub_obj(hex::encode(publisher.verifying_key().to_bytes())),"ru-delegation-ops":pub_obj(hex::encode(ks[3].verifying_key().to_bytes()))},
            "roles":[{"name":"ru-publisher","paths":["packs/ru/*"],"threshold":1,"keyids":["ru-test-publisher","ru-delegation-ops"]}]}
        }),
        &s,
    )?;
    let snapshot = envelope(
        json!({"_type":"snapshot","version":v,"expires":ts(13)?,"meta":{"targets.json":link(&targets,v),"ru-publisher.json":link(&del_raw,v)}}),
        &s,
    )?;
    let timestamp = envelope(
        json!({"_type":"timestamp","version":v,"expires":ts(2)?,"meta":{"snapshot.json":link(&snapshot,v)}}),
        &s,
    )?;
    let export = envelope(json!({"exportedAtUtc":ts(0)?,"targetSha256":digest}), &s)?;
    Ok(Release {
        request: json!({"target":target,"archive":STANDARD.encode(&archive),"module":STANDARD.encode(&wasm),"metadata":{"roots":[],"timestamp":timestamp,"snapshot":snapshot,"targets":targets,"delegated":["ru-publisher",del_raw],"export":export}}),
        root,
        digest,
        version: version.into(),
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
INSERT INTO tax_jurisdiction(id,iso_code,level,name,currency_code,valid_from)
 SELECT 'tax_01J00000000000000000000420','RU','COUNTRY','RU','RUB','2020-01-01'
 WHERE NOT EXISTS (SELECT 1 FROM tax_jurisdiction WHERE iso_code='RU' AND valid_to IS NULL);
INSERT INTO ref_currency(id,code,numeric_code,minor_exponent,rounding_mode_amount,rounding_mode_price,created_at)
 VALUES('cur_01J00000000000000000000643','RUB','643',2,'HALF_UP','HALF_UP',1),
       ('cur_01J00000000000000000000840','USD','840',2,'HALF_UP','HALF_UP',1) ON CONFLICT(code) DO NOTHING;
INSERT INTO regc_package(id,created_at,version,channel,scope,content_schema_version,signature_meta,manifest_hash,pack_kind) \
 SELECT '{pkg_id}',1000,'{}','stable','global',2,'{meta}','{}','federal_base' WHERE NOT EXISTS (SELECT 1 FROM regc_package WHERE manifest_hash='{}');
INSERT INTO party_party(id,org_id,created_at,kind,name,name_sort_key,ext,is_active,is_folder,hierarchy_path) VALUES('{BUYER_PARTY}','{org}',1000,'legal_entity','Buyer LLC','Buyer LLC','{{}}',{bt},{bf},'/') ON CONFLICT(org_id,id) DO NOTHING;
INSERT INTO party_party(id,org_id,created_at,kind,name,name_sort_key,ext,is_active,is_folder,hierarchy_path) VALUES('{SELLER_PARTY}','{org}',1000,'legal_entity','Seller IP','Seller IP','{{}}',{bt},{bf},'/') ON CONFLICT(org_id,id) DO NOTHING;
INSERT INTO cat_contract(id,org_id,created_at,party_id,contract_number,contract_date,currency,is_active) VALUES('{BUYER_CONTRACT}','{org}',1000,'{BUYER_PARTY}','BUY-2025/01','2025-10-01','RUB',{bt}) ON CONFLICT(org_id,id) DO NOTHING;
INSERT INTO cat_contract(id,org_id,created_at,party_id,contract_number,contract_date,currency,is_active) VALUES('{RECLASS_CONTRACT}','{org}',1000,'{BUYER_PARTY}','VAT-RECLASS','2026-01-01','USD',{bt}) ON CONFLICT(org_id,id) DO NOTHING;
INSERT INTO cat_contract(id,org_id,created_at,party_id,contract_number,contract_date,currency,is_active) VALUES('{REWIND_CONTRACT}','{org}',1000,'{BUYER_PARTY}','VAT-REWIND','2026-01-01','USD',{bt}) ON CONFLICT(org_id,id) DO NOTHING;
INSERT INTO fin_account(id,org_id,code,book_scope,created_at,kind,currency,opened_on) VALUES('acc_01J00000000000000000000428','{org}','FX.SPOT','MGMT',1000,'active','RUB','2024-01-01') ON CONFLICT(org_id,id) DO NOTHING;
INSERT INTO fin_account_version(id,org_id,account_id,code,created_at,account_class,account_kind,is_postable,is_tax_tracked_nu,name_i18n,parent_path,valid_from,recorded_at) VALUES('acv_01J00000000000000000000428','{org}','acc_01J00000000000000000000428','FX.SPOT',1000,'balance','active',{bt},{bf},'{{}}','/','2024-01-01',1000) ON CONFLICT(org_id,id) DO NOTHING;",
        rel.version, rel.digest, rel.digest
    );
    for (suffix, doc, date, book, foreign, rate) in [
        ("G", FX_ADVANCE_A, "2026-04-11", "RSBU", 123, 90),
        ("P", RECLASS_ADVANCE_A, "2026-04-11", "RSBU", 123, 90),
        ("Q", RECLASS_ADVANCE_B, "2026-04-21", "RSBU", 123, 90),
        ("K", REWIND_ADVANCE_A, "2026-04-11", "RSBU", 123, 90),
        ("M", REWIND_ADVANCE_B, "2026-04-11", "RSBU", 123, 90),
        ("H", FX_ADVANCE_B, "2026-04-11", "RSBU", 123, 90),
        ("8", DOC_ADV_USD_2026, "2026-04-08", "MGMT", 122_000, 90_i64),
        ("B", FX_SALE, "2026-04-12", "MGMT", 123, 90),
        ("C", FX_PURCHASE, "2026-04-12", "RSBU", 127, 90),
        ("F", HISTORIC_PURCHASE, "2026-04-12", "RSBU", 127, 90),
        ("E", OVERVALUED_PURCHASE, "2026-04-12", "RSBU", 127, 90),
        ("S", REVERSAL_PURCHASE, "2026-04-12", "RSBU", 127, 90),
        // A valuation on the second claim date would double the deduction if looked up again.
        ("D", FX_PURCHASE, "2026-05-20", "MGMT", 127, 180),
    ] {
        let base = foreign * rate;
        let nano = rate * 1_000_000_000;
        sql.push_str(&format!(
            "INSERT INTO fin_fx_revaluation(id,org_id,book_code,reval_trigger,eval_date,source_id,account_version_id,rate_ref,rate_date,currency,functional_currency,foreign_amount_minor,prev_rate_nano,new_rate_nano,unit_scale,prev_bu_base_minor,new_bu_base_minor,delta_bu_minor,prev_nu_base_minor,new_nu_base_minor,delta_nu_base_minor,settled_nu_hist_minor,delta_nu_realized_minor,pack_sha256,rule_snapshot_hash,created_at_ms) \
             VALUES('fxr_01J0000000000000000000042{suffix}','{org}','{book}','ACCOUNT_OPERATION','{date}','{doc}','acv_01J00000000000000000000428','CBR:USD:{date}','{date}','USD','RUB',{foreign},{nano},{nano},1,{base},{base},0,{base},{base},0,0,0,'{dig}','{dig}',1000) ON CONFLICT(org_id,id) DO NOTHING;"
        ));
    }
    for (suffix, date, rate) in [
        ("G", "2026-04-11", 90_i64),
        ("J", "2026-04-20", 92),
        ("K", "2026-04-19", 92),
        ("Q", "2026-04-21", 90),
    ] {
        let ms = aifina_core::BusinessDate::parse(date)
            .and_then(aifina_core::BusinessDate::to_utc_midnight_ms)
            .map_err(|e| e.to_string())?;
        let nano = rate * 1_000_000_000;
        sql.push_str(&format!(
            "INSERT INTO ref_exchange_rate (id,created_at,currency_from,currency_to,rate_type,rate_date,source,rate_nano,unit_scale,method) \
             VALUES ('fxq_01J0000000000000000000042{suffix}',1000,'USD','RUB','CBR_OFFICIAL',{ms},'CBR',{nano},1,'DIRECT') ON CONFLICT DO NOTHING;"
        ));
    }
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
INSERT INTO tax_entry_tag(org_id,ledger_entry_id,tag_code,tag_sign) VALUES('{P41_ORG_ID}','tax_01J0000000000000000000041G','RU:VAT:S3:L010:TAX',1) ON CONFLICT(ledger_entry_id,tag_code) DO NOTHING;
INSERT INTO fin_month_close_run(id,org_id,book_code,posting_period,input_fingerprint,status,started_at) VALUES('mcr_01J0000000000000000000041A','{P41_ORG_ID}','RSBU','2025-12','{h2}','RUNNING',1000);
INSERT INTO tax_vat_170_proportion_snap(id,org_id,close_run_id,vat_period,taxable_revenue_minor,exempt_revenue_149_minor,direct_exempt_cost_minor,allocated_ohr_exempt_minor,total_aggregate_cost_minor,exempt_cost_share_ppm,barrier_5pct_passed,mixed_pool_vat_19_minor,deductible_6802_minor,capitalized_cost_minor,posted_entry_id,created_at)
VALUES('tax_01J0000000000000000000041S','{P41_ORG_ID}','mcr_01J0000000000000000000041A','2025-Q4',6000,4000,420,0,10000,42000,{bt},10000,10000,0,'jrn_01J00000000000000000000001',1000);"
    )
}
