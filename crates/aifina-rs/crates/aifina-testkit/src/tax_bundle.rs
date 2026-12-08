//! Reproducible signed releases with one known rate and one independent golden amount.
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
    let signatures = signers
        .iter()
        .map(|(keyid, k)| json!({"keyid":keyid,"sig":hex::encode(k.sign(&bytes).to_bytes())}))
        .collect::<Vec<_>>();
    canonical(&json!({"signed":signed,"signatures":signatures}))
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
/// Build a future amendment with a new effective date and rational numerator.
pub fn dated_release(
    at: i64,
    revision: u32,
    expected: i64,
    from: &str,
    numerator: i64,
) -> Result<Release, String> {
    let keys = [
        SigningKey::from_bytes(&[11; 32]),
        SigningKey::from_bytes(&[12; 32]),
        SigningKey::from_bytes(&[13; 32]),
    ];
    let signer = [("a", &keys[0])];
    let time = |days: i64| {
        jiff::Timestamp::from_second(at + days * 86400)
            .map(|t| t.to_string())
            .map_err(|e| e.to_string())
    };
    let keys_json=["a","b","c"].iter().zip(&keys).map(|(id,k)|(id.to_string(),json!({"keytype":"ed25519","scheme":"ed25519","keyval":{"public":hex::encode(k.verifying_key().to_bytes())}}))).collect::<BTreeMap<_,_>>();
    let role = json!({"threshold":1,"keyids":["a"]});
    let root = envelope(
        json!({"_type":"root","version":1,"expires":time(360)?,"keys":keys_json,"roles":{"root":{"threshold":2,"keyids":["a","b","c"]},"timestamp":role,"snapshot":role,"targets":role}}),
        &[signer[0], ("b", &keys[1])],
    )?;
    let version = format!("{revision}.0.0");
    let money = |n: i64| json!({"minor":n.to_string(),"currency":"USD"});
    let rule = json!({"rule_code":"standard","valid_from":from,"rate_num":numerator,"rate_den":10,"rounding_mode":"HALF_UP","condition_cel":"base_minor > 0","repartition":{"net":1},"gl_role":"liability","legal_source_ref":"schedule/1"});
    let preset = json!({"code":"general","eligibility":"turnover_minor >= 0","name":"General","tax_family":"SALES_USE","accounting_basis":"ACCRUAL","deduction_mode":"NONE","filing_cadence":"MONTHLY","currency":"USD","exponent":2,"coa_profile":"general","threshold":money(1000),"threshold_rule":"standard"});
    let mut ineligible = preset.clone();
    ineligible["code"] = json!("ineligible");
    ineligible["eligibility"] = json!("turnover_minor < 0");
    let mut missing = preset.clone();
    missing["code"] = json!("missing");
    missing["eligibility"] = json!("required_fact == 1");
    let basis = json!({"amount":money(1005),"reporting_amount":money(1005),"exponent":2,"reporting_exponent":2});
    let module = country_component()?;
    let mut forms = json!({"general":{"procedure":"rollup","version":"1","schema":"return.xsd","controls":{"balance":"tag_sum('net') >= 0"}},"critical":{"procedure":"rollup","version":"1","schema":"return.xsd","controls":{"balance":"false"}}});
    forms["adjustment"] = json!({"procedure":"difference","version":"1","schema":"return.xsd","controls":{"check":"tag_sum('difference') == 0"}});
    forms["invalid"] =
        json!({"procedure":"rollup","version":"1","schema":"wrong.xsd","controls":{}});
    forms["general"]["cells"] = json!({"main":{"total":"net"}});
    forms["general"]["controls"]["crosscheck"] =
        json!("read_cell('main','total',1) == sum_rows('tax_ledger_entry','tax_minor','')");
    let files = BTreeMap::from([
        (
            "catalogs/coverage_registry.json",
            json!({"ZZ":"VerifiedRateActive"}),
        ),
        ("rules.json", json!([rule])),
        (
            "onboarding_presets.json",
            json!([preset, ineligible, missing]),
        ),
        ("coa_profile.json", json!({"liability":"2100"})),
        ("report_mappings.json", forms),
        (
            "golden_tests/calculation.json",
            json!([{"basis":basis,"date":from,"doc_type":"invoice","expected":money(expected)}]),
        ),
    ]);
    let mut files = files
        .into_iter()
        .map(|(n, v)| Ok((n, canonical(&v)?.into_bytes())))
        .collect::<Result<BTreeMap<_, _>, String>>()?;
    files.insert("return.xsd",br#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="return" type="xs:string"/></xs:schema>"#.to_vec());
    files.insert("wrong.xsd",br#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="wrong" type="xs:string"/></xs:schema>"#.to_vec());
    let inventory = files
        .iter()
        .map(|(path, b)| json!({"path":path,"size_bytes":b.len(),"sha256":sha(b)}))
        .collect::<Vec<_>>();
    let manifest = canonical(
        &json!({"packId":"general","contentPackVersion":2,"version":version,"minSdkVersion":"0.1.0","jurisdiction":"ZZ","channel":"stable","packKind":"federal_base","files":inventory,"wasm_module_sha256":sha(&module)}),
    )?;
    files.insert(
        "manifest.jcs.sig",
        keys[0].sign(manifest.as_bytes()).to_bytes().to_vec(),
    );
    files.insert("manifest.jcs.json", manifest.into_bytes());
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    for (name, bytes) in files {
        zip.start_file(
            name,
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored),
        )
        .map_err(|e| e.to_string())?;
        zip.write_all(&bytes).map_err(|e| e.to_string())?;
    }
    let archive = zip.finish().map_err(|e| e.to_string())?.into_inner();
    let digest = sha(&archive);
    let targets = envelope(
        json!({"_type":"targets","version":revision,"expires":time(89)?,"targets":{"general.atcp":{"length":archive.len(),"hashes":{"sha256":digest}}}}),
        &signer,
    )?;
    let snapshot = envelope(
        json!({"_type":"snapshot","version":revision,"expires":time(13)?,"meta":{"targets.json":link(&targets,revision)}}),
        &signer,
    )?;
    let timestamp = envelope(
        json!({"_type":"timestamp","version":revision,"expires":time(2)?,"meta":{"snapshot.json":link(&snapshot,revision)}}),
        &signer,
    )?;
    let export = envelope(
        json!({"exportedAtUtc":time(0)?,"targetSha256":digest}),
        &signer,
    )?;
    let request = json!({"target":"general.atcp","archive":STANDARD.encode(archive),"module":STANDARD.encode(&module),"metadata":{"roots":[],"timestamp":timestamp,"snapshot":snapshot,"targets":targets,"export":export}});
    Ok(Release {
        request,
        root,
        digest,
        version,
    })
}
/// Idempotent publisher catalog seed and a pre-existing source document for both real stores.
pub fn catalog_sql(org: &OrgId, releases: &[&Release]) -> Result<String, String> {
    let mut seed=format!("INSERT INTO tax_jurisdiction(id,iso_code,level,name,currency_code,valid_from) VALUES ('tax_01J00000000000000000000001','ZZ','COUNTRY','Fixture','USD','2020-01-01') ON CONFLICT(id) DO NOTHING;
INSERT INTO doc_header(id,org_id,created_at,doc_type,number,doc_date,economic_date,status,currency,total_minor,total_tax_minor,origin,ext,posted_at,posted_by,draft_revision) VALUES ('{DOCUMENT}','{org}',1000,'invoice','1',1000,'2026-03-07','POSTED','USD',1005,101,'manual','{{}}',1000,'operator',1) ON CONFLICT(org_id,id) DO NOTHING;");
    for (n, date) in [(2, "2026-03-08"), (3, "2026-03-09")] {
        seed.push_str(&format!("INSERT INTO doc_header(id,org_id,created_at,doc_type,number,doc_date,economic_date,status,currency,total_minor,total_tax_minor,origin,ext,posted_at,posted_by,draft_revision) SELECT 'doc_01J0000000000000000000000{n}',org_id,created_at,doc_type,'{n}',doc_date,'{date}',status,currency,total_minor,total_tax_minor,origin,ext,posted_at,posted_by,draft_revision FROM doc_header WHERE org_id='{org}' AND id='{DOCUMENT}' ON CONFLICT(org_id,id) DO NOTHING;"));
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
    let mut sql=format!("INSERT INTO ref_currency(id,code,numeric_code,minor_exponent,rounding_mode_amount,rounding_mode_price,created_at) VALUES('cur_01J00000000000000000000078','EUR','978',2,'HALF_UP','HALF_UP',1) ON CONFLICT(code) DO NOTHING;
        INSERT INTO fin_account(id,org_id,code,book_scope,created_at,kind,currency,opened_on) VALUES('acc_01J00000000000000000000078','{org}','2100','MGMT',1,'active','USD','2020-01-01');
        INSERT INTO fin_account_version(id,org_id,account_id,code,created_at,account_class,account_kind,is_postable,name_i18n,parent_path,valid_from,recorded_at) VALUES('acv_01J00000000000000000000078','{org}','acc_01J00000000000000000000078','2100',1,'balance','active',TRUE,'{{}}','/','2020-01-01',1);");
    for (n, mode) in [
        FxClauseMode::None,
        FxClauseMode::CbrSpot,
        FxClauseMode::CbrPlusPct,
        FxClauseMode::Corridor,
        FxClauseMode::FixedRate,
    ]
    .into_iter()
    .enumerate()
    {
        let rule = ContractFxRule {
            id: None,
            contract_id: PrefixedUlid::generate("ctr").map_err(|e| e.to_string())?,
            clause_mode: mode,
            rate_date_shift_days: 0,
            spread_bps: if mode == FxClauseMode::CbrPlusPct {
                200
            } else {
                0
            },
            corridor_min_nano: (mode == FxClauseMode::Corridor).then_some(85_000_000_000),
            corridor_max_nano: (mode == FxClauseMode::Corridor).then_some(88_000_000_000),
            fixed_rate_nano: (mode == FxClauseMode::FixedRate).then_some(93_000_000_000),
            valid_from: BusinessDate::parse("2020-01-01").map_err(|e| e.to_string())?,
            valid_to: None,
        };
        let rate = ContractUeCalculator::effective_rate_nano(&rule, Some(90_000_000_000))
            .map_err(|e| e.to_string())?;
        let base = FxRateResolver::convert_minor(100, 2, 2, rate, 1, RoundingMode::HalfUp)
            .map_err(|e| e.to_string())?;
        let doc = format!("doc_01J0000000000000000000008{n}");
        let hash = "a".repeat(64);
        sql.push_str(&format!("INSERT INTO doc_header(id,org_id,created_at,doc_type,number,doc_date,economic_date,status,currency,total_minor,total_tax_minor,origin,ext,posted_at,posted_by,draft_revision) SELECT '{doc}',org_id,created_at,doc_type,'FX-{n}',doc_date,economic_date,status,'EUR',100,10,origin,ext,posted_at,posted_by,draft_revision FROM doc_header WHERE org_id='{org}' AND id='{DOCUMENT}';
            INSERT INTO fin_fx_revaluation(id,org_id,book_code,reval_trigger,eval_date,source_id,account_version_id,rate_ref,rate_date,currency,functional_currency,foreign_amount_minor,prev_rate_nano,new_rate_nano,unit_scale,prev_bu_base_minor,new_bu_base_minor,delta_bu_minor,prev_nu_base_minor,new_nu_base_minor,delta_nu_base_minor,settled_nu_hist_minor,delta_nu_realized_minor,pack_sha256,rule_snapshot_hash,created_at_ms)
            VALUES('fxr_01J0000000000000000000008{n}','{org}','MGMT','ACCOUNT_OPERATION','2026-03-07','{doc}','acv_01J00000000000000000000078','effective:{n}','2026-03-07','EUR','USD',100,{rate},{rate},1,{base},{base},0,{base},{base},0,0,0,'{hash}','{hash}',1000);"));
    }
    Ok(sql)
}
/// Known posted document with 1,005 input minor units.
pub const DOCUMENT: &str = "doc_01J00000000000000000000001";

/// Embed the production WIT and lift the test guest's canonical ABI exports.
pub fn country_component() -> Result<Vec<u8>, String> {
    let mut resolve = wit_parser::Resolve::default();
    let pkg = resolve
        .push_source(
            "aifina-tax.wit",
            include_str!("../../../../../contracts/wit/aifina-tax.wit"),
        )
        .map_err(|e| e.to_string())?;
    let world = resolve
        .select_world(&[pkg], Some("country-tax-pack"))
        .map_err(|e| e.to_string())?;
    let mut core = include_bytes!("../fixtures/tax/return.wasm").to_vec();
    wit_component::embed_component_metadata(
        &mut core,
        &resolve,
        world,
        wit_component::StringEncoding::UTF8,
        false,
    )
    .map_err(|e| e.to_string())?;
    wit_component::ComponentEncoder::default()
        .module(&core)
        .and_then(|e| e.validate(true).encode())
        .map_err(|e| format!("{e:#}"))
}
