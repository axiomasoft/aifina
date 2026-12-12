//! Reproducible signed releases with multi-role GL profiles, overlays, and golden vectors.
use aifina_core::{OrgId, canonicalize_jcs_bytes, canonicalize_jcs_string};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use ed25519_dalek::{Signer, SigningKey};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::{Cursor, Write};
use zip::{ZipWriter, write::SimpleFileOptions};

fn sha(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}
fn canonical(value: &Value) -> Result<String, String> {
    canonicalize_jcs_string(value).map_err(|e| e.to_string())
}
/// Create a canonical metadata envelope with the specified distinct test signers.
pub fn envelope(signed: Value, signers: &[(&str, &SigningKey)]) -> Result<String, String> {
    let bytes = canonicalize_jcs_bytes(&signed).map_err(|e| e.to_string())?;
    let sigs: Vec<_> = signers
        .iter()
        .map(|(k, sk)| json!({"keyid":k,"sig":hex::encode(sk.sign(&bytes).to_bytes())}))
        .collect();
    canonical(&json!({"signed":signed,"signatures":sigs}))
}
fn link(raw: &str, version: u32) -> Value {
    json!({"version":version,"length":raw.len(),"hashes":{"sha256":sha(raw.as_bytes())}})
}
/// Signed wire command and global catalog registration for a release.
pub struct Release {
    /// Body passed through CommandBus.
    pub request: Value,
    /// Trusted root provisioned by the external publisher.
    pub root: String,
    /// Archive digest independently registered by the publisher.
    pub digest: String,
    /// Semantic version.
    pub version: String,
}
/// Build release N. Setting the golden expectation to 102 exercises a late refusal by one minor.
pub fn release(at: i64, revision: u32, expected: i64) -> Result<Release, String> {
    dated_release(at, revision, expected, "2020-01-01", 1)
}
fn sign_release(
    at: i64,
    rev: u32,
    target: &str,
    version: &str,
    mut files: BTreeMap<&str, Vec<u8>>,
    manifest: String,
    module: Option<&[u8]>,
) -> Result<Release, String> {
    let ks = [11, 12, 13].map(|b| SigningKey::from_bytes(&[b; 32]));
    let s = [("a", &ks[0])];
    let ts = |d: i64| {
        jiff::Timestamp::from_second(at + d * 86400)
            .map(|t| t.to_string())
            .map_err(|e| e.to_string())
    };
    let kj: BTreeMap<_, _> = ["a", "b", "c"].iter().zip(&ks).map(|(id, k)| {
        ((*id).to_owned(), json!({"keytype":"ed25519","scheme":"ed25519","keyval":{"public":hex::encode(k.verifying_key().to_bytes())}}))
    }).collect();
    let role = json!({"threshold":1,"keyids":["a"]});
    let root_v = json!({"_type":"root","version":1,"expires":ts(360)?,"keys":kj,"roles":{"root":{"threshold":2,"keyids":["a","b","c"]},"timestamp":role,"snapshot":role,"targets":role}});
    let root = envelope(root_v, &[s[0], ("b", &ks[1])])?;
    files.insert(
        "manifest.jcs.sig",
        ks[0].sign(manifest.as_bytes()).to_bytes().to_vec(),
    );
    files.insert("manifest.jcs.json", manifest.into_bytes());
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    let opts = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    for (name, bytes) in files {
        zip.start_file(name, opts).map_err(|e| e.to_string())?;
        zip.write_all(&bytes).map_err(|e| e.to_string())?;
    }
    let archive = zip.finish().map_err(|e| e.to_string())?.into_inner();
    let digest = sha(&archive);
    let tgt_v = json!({"_type":"targets","version":rev,"expires":ts(89)?,"targets":{target:{"length":archive.len(),"hashes":{"sha256":digest}}}});
    let targets = envelope(tgt_v, &s)?;
    let sn_v = json!({"_type":"snapshot","version":rev,"expires":ts(13)?,"meta":{"targets.json":link(&targets,rev)}});
    let snapshot = envelope(sn_v, &s)?;
    let ts_v = json!({"_type":"timestamp","version":rev,"expires":ts(2)?,"meta":{"snapshot.json":link(&snapshot,rev)}});
    let timestamp = envelope(ts_v, &s)?;
    let export = envelope(json!({"exportedAtUtc":ts(0)?,"targetSha256":digest}), &s)?;
    let mut request = json!({"target":target,"archive":STANDARD.encode(archive),"metadata":{"roots":[],"timestamp":timestamp,"snapshot":snapshot,"targets":targets,"export":export}});
    if let Some(m) = module {
        request["module"] = json!(STANDARD.encode(m));
    }
    Ok(Release {
        request,
        root,
        digest,
        version: version.into(),
    })
}
fn inventory(files: &BTreeMap<&str, Vec<u8>>) -> Vec<Value> {
    files
        .iter()
        .map(|(p, b)| json!({"path":p,"size_bytes":b.len(),"sha256":sha(b)}))
        .collect()
}
fn money_usd(n: i64) -> Value {
    json!({"minor":n.to_string(),"currency":"USD"})
}
fn put<'a>(m: &mut BTreeMap<&'a str, Vec<u8>>, k: &'a str, v: Value) -> Result<(), String> {
    m.insert(k, canonical(&v)?.into_bytes());
    Ok(())
}
/// Build a future amendment with a new effective date and rational numerator.
pub fn dated_release(
    at: i64,
    rev: u32,
    expected: i64,
    from: &str,
    num: i64,
) -> Result<Release, String> {
    scoped_release(at, rev, expected, from, num, None, None)
}

// The credit-only filing maps its sole box to the form's total control.
pub(crate) fn scoped_release(
    at: i64,
    rev: u32,
    expected: i64,
    from: &str,
    num: i64,
    end: Option<&str>,
    credit: Option<i64>,
) -> Result<Release, String> {
    let ver = format!("{rev}.0.0");
    let mut rules = json!([
        {"rule_code":"standard","valid_from":from,"rate_num":num,"rate_den":10,"rounding_mode":"HALF_UP","condition_cel":"doc_type == 'invoice' && base_minor > 0","repartition":{"net":1},"entry_kind":"TAX_OUTPUT","gl_role":"liability","legal_source_ref":"schedule/1"},
        {"rule_code":"credit_input","valid_from":from,"rate_num":1,"rate_den":10,"rounding_mode":"HALF_UP","condition_cel":"doc_type == 'bill' && base_minor > 0","repartition":{"credit":1},"entry_kind":"TAX_INPUT","gl_role":"credit","legal_source_ref":"schedule/2"},
        {"rule_code":"transit_advance","valid_from":from,"rate_num":1,"rate_den":11,"rounding_mode":"HALF_UP","condition_cel":"doc_type == 'advance' && base_minor > 0","repartition":{"transit_a":1,"transit_b":1},"entry_kind":"TAX_ADVANCE","gl_role":"transit","legal_source_ref":"schedule/3"}
    ]);
    if let Some(end) = end {
        for rule in rules.as_array_mut().ok_or("rules array")? {
            rule["valid_to"] = json!(end);
        }
    }
    if let Some(rate) = credit {
        rules[1]["rate_num"] = json!(rate);
        rules[1]["repartition"] = json!({"net":1});
    }
    let pr = |code: &str, elig: &str| json!({"code":code,"eligibility":elig,"name":"General","tax_family":"SALES_USE","accounting_basis":"ACCRUAL","deduction_mode":"NONE","filing_cadence":"MONTHLY","currency":"USD","exponent":2,"coa_profile":"general","threshold":money_usd(1000),"threshold_rule":"standard"});
    let basis = json!({"amount":money_usd(1005),"reporting_amount":money_usd(1005),"exponent":2,"reporting_exponent":2});
    let module = country_component()?;
    let forms = json!({
        "general":{"procedure":"rollup","version":"1","schema":"return.xsd","cells":{"main":{"total":"net"}},"controls":{"balance":"tag_sum('net') >= 0","crosscheck":"read_cell('main','total',1) == sum_rows('tax_ledger_entry','tax_minor','')"}},
        "critical":{"procedure":"rollup","version":"1","schema":"return.xsd","controls":{"balance":"false"}},
        "adjustment":{"procedure":"difference","version":"1","schema":"return.xsd","controls":{"check":"tag_sum('difference') == 0"}},
        "invalid":{"procedure":"rollup","version":"1","schema":"wrong.xsd","controls":{}}
    });
    let presets = json!([
        pr("general", "turnover_minor >= 0"),
        pr(
            "conditional",
            "coverage_state == 'ConditionalExemption' && turnover_minor >= 0"
        ),
        pr("ineligible", "turnover_minor < 0"),
        pr("missing", "required_fact == 1")
    ]);
    let mut files = BTreeMap::new();
    put(
        &mut files,
        "catalogs/coverage_registry.json",
        json!({"ZZ":"VerifiedRateActive"}),
    )?;
    put(&mut files, "rules.json", rules)?;
    put(&mut files, "onboarding_presets.json", presets)?;
    put(
        &mut files,
        "coa_profile.json",
        json!({"liability":"2100","credit":"1400","transit":"1900"}),
    )?;
    put(&mut files, "report_mappings.json", forms)?;
    put(
        &mut files,
        "golden_tests/calculation.json",
        json!([{"basis":basis,"date":from,"doc_type":"invoice","expected":money_usd(expected)}]),
    )?;
    files.insert("return.xsd", br#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="return" type="xs:string"/></xs:schema>"#.to_vec());
    files.insert("wrong.xsd", br#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="wrong" type="xs:string"/></xs:schema>"#.to_vec());
    let mf = json!({"packId":"general","contentPackVersion":2,"version":ver,"minSdkVersion":"0.1.0","jurisdiction":"ZZ","channel":"stable","packKind":"federal_base","extensionSlots":["regional_rate"],"files":inventory(&files),"wasm_module_sha256":sha(&module)});
    sign_release(
        at,
        rev,
        "general.atcp",
        &ver,
        files,
        canonical(&mf)?,
        Some(&module),
    )
}
/// Build a signed regional overlay targeting territory `ZZ-01` with a configurable coverage state.
pub fn regional_overlay(
    at: i64,
    rev: u32,
    pack_id: &str,
    coverage: &str,
    range: &str,
    slot: &str,
) -> Result<Release, String> {
    let basis = json!({"amount":money_usd(1005),"reporting_amount":money_usd(1005),"exponent":2,"reporting_exponent":2});
    let rule = json!({"rule_code":slot,"valid_from":"2020-01-01","rate_num":1,"rate_den":20,"rounding_mode":"HALF_UP","condition_cel":"doc_type == 'regional' && base_minor > 0","repartition":{"net":1},"entry_kind":"TAX_OUTPUT","gl_role":"liability","legal_source_ref":"regional/1"});
    let mut files = BTreeMap::new();
    put(
        &mut files,
        "catalogs/coverage_registry.json",
        json!({"ZZ-01": coverage}),
    )?;
    put(&mut files, "rules.json", json!([rule]))?;
    put(
        &mut files,
        "golden_tests/calculation.json",
        json!([{"basis":basis,"date":"2026-03-07","doc_type":"invoice","expected":money_usd(101)}]),
    )?;
    let mf = json!({"packId":pack_id,"contentPackVersion":2,"version":"1.0.0","minSdkVersion":"0.1.0","jurisdiction":"ZZ","channel":"stable","packKind":"regional_overlay","parentBasePackId":"general","parentBaseVersionRange":range,"populatedSlots":[slot],"targetRegionCode":"ZZ-01","files":inventory(&files)});
    let target = format!("{pack_id}.atcp");
    sign_release(at, rev, &target, "1.0.0", files, canonical(&mf)?, None)
}
/// Idempotent publisher catalog seed and pre-existing source documents for both real stores.
pub fn catalog_sql(org: &OrgId, releases: &[&Release]) -> Result<String, String> {
    let mut seed = format!("UPDATE core_organization SET settings='{{\"taxRegionCode\":\"ZZ-01\"}}' WHERE id='{org}';
INSERT INTO tax_jurisdiction(id,iso_code,level,name,currency_code,valid_from) VALUES ('tax_01J00000000000000000000001','ZZ','COUNTRY','Fixture','USD','2020-01-01') ON CONFLICT(id) DO NOTHING;");
    for (id, kind, num, date, tot, tax) in [
        (DOCUMENT, "invoice", "1", "2026-03-07", 1005, 101),
        (
            "doc_01J00000000000000000000002",
            "invoice",
            "2",
            "2026-03-08",
            1005,
            101,
        ),
        (
            "doc_01J00000000000000000000003",
            "invoice",
            "3",
            "2026-03-09",
            1005,
            101,
        ),
        (BILL_DOCUMENT, "bill", "B-1", "2026-03-07", 505, 51),
        (ADVANCE_DOCUMENT, "advance", "A-1", "2026-03-07", 1001, 91),
    ] {
        seed.push_str(&format!("INSERT INTO doc_header(id,org_id,created_at,doc_type,number,doc_date,economic_date,status,currency,total_minor,total_tax_minor,origin,ext,posted_at,posted_by,draft_revision) VALUES ('{id}','{org}',1000,'{kind}','{num}',1000,'{date}','POSTED','USD',{tot},{tax},'manual','{{}}',1000,'operator',1) ON CONFLICT(org_id,id) DO NOTHING;"));
    }
    seed.push_str(&posted_fx(org)?);
    for r in releases {
        let meta = canonical(&json!({"trustedRootJcs":r.root}))?.replace('\'', "''");
        let id = aifina_core::TaxId::generate();
        seed.push_str(&format!("INSERT INTO regc_package(id,created_at,version,channel,scope,content_schema_version,signature_meta,manifest_hash,pack_kind) SELECT '{id}',1000,'{}','stable','global',2,'{meta}','{}','federal_base' WHERE NOT EXISTS (SELECT 1 FROM regc_package WHERE manifest_hash='{}');",r.version,r.digest,r.digest));
    }
    Ok(seed)
}
fn posted_fx(org: &OrgId) -> Result<String, String> {
    use aifina_core::{BusinessDate, PrefixedUlid, RoundingMode};
    use aifina_ledger::domain::fx::{
        ContractFxRule, ContractUeCalculator, FxClauseMode, FxRateResolver,
    };
    let mut sql = "INSERT INTO ref_currency(id,code,numeric_code,minor_exponent,rounding_mode_amount,rounding_mode_price,created_at) VALUES('cur_01J00000000000000000000078','EUR','978',2,'HALF_UP','HALF_UP',1) ON CONFLICT(code) DO NOTHING;".to_owned();
    for (book, pfx) in [("MGMT", '7'), ("RSBU", '6')] {
        for &(code, kind, hex, rsbu_nu) in ACCOUNT_DEFS {
            let s = format!("01J000000000000000000000{pfx}{hex}");
            let nu = if book == "RSBU" && rsbu_nu {
                "TRUE"
            } else {
                "FALSE"
            };
            sql.push_str(&format!("INSERT INTO fin_account(id,org_id,code,book_scope,created_at,kind,currency,opened_on) VALUES('acc_{s}','{org}','{code}','{book}',1,'{kind}','USD','2020-01-01') ON CONFLICT(org_id,id) DO NOTHING;
INSERT INTO fin_account_version(id,org_id,account_id,code,created_at,account_class,account_kind,is_postable,is_tax_tracked_nu,name_i18n,parent_path,valid_from,recorded_at) VALUES('acv_{s}','{org}','acc_{s}','{code}',1,'balance','{kind}',TRUE,{nu},'{{}}','/','2020-01-01',1) ON CONFLICT(org_id,id) DO NOTHING;"));
        }
    }
    let modes = [
        FxClauseMode::None,
        FxClauseMode::CbrSpot,
        FxClauseMode::CbrPlusPct,
        FxClauseMode::Corridor,
        FxClauseMode::FixedRate,
    ];
    let vf = BusinessDate::parse("2020-01-01").map_err(|e| e.to_string())?;
    let hash = "a".repeat(64);
    for (n, mode) in modes.into_iter().enumerate() {
        let rule = ContractFxRule {
            id: None,
            contract_id: PrefixedUlid::generate("ctr").map_err(|e| e.to_string())?,
            clause_mode: mode,
            rate_date_shift_days: 0,
            spread_bps: i32::from(mode == FxClauseMode::CbrPlusPct) * 200,
            corridor_min_nano: (mode == FxClauseMode::Corridor).then_some(85_000_000_000),
            corridor_max_nano: (mode == FxClauseMode::Corridor).then_some(88_000_000_000),
            fixed_rate_nano: (mode == FxClauseMode::FixedRate).then_some(93_000_000_000),
            valid_from: vf,
            valid_to: None,
        };
        let rate = ContractUeCalculator::effective_rate_nano(&rule, Some(90_000_000_000))
            .map_err(|e| e.to_string())?;
        let base = FxRateResolver::convert_minor(100, 2, 2, rate, 1, RoundingMode::HalfUp)
            .map_err(|e| e.to_string())?;
        let doc = format!("doc_01J0000000000000000000008{n}");
        sql.push_str(&format!("INSERT INTO doc_header(id,org_id,created_at,doc_type,number,doc_date,economic_date,status,currency,total_minor,total_tax_minor,origin,ext,posted_at,posted_by,draft_revision) SELECT '{doc}',org_id,created_at,doc_type,'FX-{n}',doc_date,economic_date,status,'EUR',100,10,origin,ext,posted_at,posted_by,draft_revision FROM doc_header WHERE org_id='{org}' AND id='{DOCUMENT}';
INSERT INTO fin_fx_revaluation(id,org_id,book_code,reval_trigger,eval_date,source_id,account_version_id,rate_ref,rate_date,currency,functional_currency,foreign_amount_minor,prev_rate_nano,new_rate_nano,unit_scale,prev_bu_base_minor,new_bu_base_minor,delta_bu_minor,prev_nu_base_minor,new_nu_base_minor,delta_nu_base_minor,settled_nu_hist_minor,delta_nu_realized_minor,pack_sha256,rule_snapshot_hash,created_at_ms) VALUES('fxr_01J0000000000000000000008{n}','{org}','MGMT','ACCOUNT_OPERATION','2026-03-07','{doc}','acv_01J00000000000000000000078','effective:{n}','2026-03-07','EUR','USD',100,{rate},{rate},1,{base},{base},0,{base},{base},0,0,0,'{hash}','{hash}',1000);"));
    }
    Ok(sql)
}
/// Known posted invoice with 1,005 input minor units (role: liability 2100).
pub const DOCUMENT: &str = "doc_01J00000000000000000000001";
/// Posted vendor bill with 505 minor units -> 51 tax credit (role: credit 1400).
pub const BILL_DOCUMENT: &str = "doc_01J00000000000000000000091";
/// Posted customer advance with 1,001 minor units -> 91 split 46+45 (role: transit 1900).
pub const ADVANCE_DOCUMENT: &str = "doc_01J00000000000000000000092";
/// Dual-book GL account templates: `(code, kind, hex_digit, rsbu_nu_tracked)`.
const ACCOUNT_DEFS: &[(&str, &str, char, bool)] = &[
    ("2100", "passive", '8', false),
    ("1400", "active", '9', false),
    ("1900", "active_passive", 'A', false),
    ("1010", "active", 'B', false),
    ("1100", "active", 'C', false),
    ("2000", "passive", 'D', false),
    ("4000", "passive", 'E', true),
    ("5000", "active", 'F', true),
];
/// Resolve the seeded `fin_account_version.id` for `(book, code)`.
pub fn profile_account_id(book: &str, code: &str) -> Result<String, String> {
    let pfx = match book {
        "MGMT" => '7',
        "RSBU" => '6',
        _ => return Err(format!("unknown book {book}")),
    };
    ACCOUNT_DEFS
        .iter()
        .find(|&&(c, _, _, _)| c == code)
        .map(|(_, _, h, _)| format!("acv_01J000000000000000000000{pfx}{h}"))
        .ok_or_else(|| format!("missing account {book}:{code}"))
}
/// Embed the production WIT and lift the test guest's canonical ABI exports.
pub fn country_component() -> Result<Vec<u8>, String> {
    let mut r = wit_parser::Resolve::default();
    let wit = include_str!("../../../contracts/wit/aifina-tax.wit");
    let pkg = r
        .push_source("aifina-tax.wit", wit)
        .map_err(|e| e.to_string())?;
    let w = r
        .select_world(&[pkg], Some("country-tax-pack"))
        .map_err(|e| e.to_string())?;
    let mut core = include_bytes!("../fixtures/tax/return.wasm").to_vec();
    wit_component::embed_component_metadata(
        &mut core,
        &r,
        w,
        wit_component::StringEncoding::UTF8,
        false,
    )
    .map_err(|e| e.to_string())?;
    wit_component::ComponentEncoder::default()
        .module(&core)
        .and_then(|e| e.validate(true).encode())
        .map_err(|e| format!("{e:#}"))
}
