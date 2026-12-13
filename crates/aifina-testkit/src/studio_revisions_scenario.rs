//! Shared Studio command, query and durable history contract.
mod bundle;
use crate::document_scenario::Call;
use aifina_core::{CommandReceiptId, canonicalize_jcs_string, jcs_sha256_hex};
use base64::{Engine as _, engine::general_purpose::STANDARD};
/// Setup, transport or evidence error.
pub type Res<T = ()> = bundle::Res<T>;
use bundle::*;
use ed25519_dalek::SigningKey;
use serde_json::{Value, json};

/// Run just this test with a fixture trust root, leaving the invoking process untouched.
pub fn publisher(test: &str) -> Res<bool> {
    let keys = canonicalize_jcs_string(
        &json!({VERIFIER:STANDARD.encode(SigningKey::from_bytes(&SEED).verifying_key().to_bytes())}),
    )?;
    if std::env::var("AXIOMA_STUDIO_VERIFIER_KEYS").ok().as_ref() == Some(&keys) {
        return Ok(true);
    }
    let status = std::process::Command::new(std::env::current_exe()?)
        .args(["--exact", test, "--nocapture"])
        .env("AXIOMA_STUDIO_VERIFIER_KEYS", keys)
        .status()?;
    assert!(status.success());
    Ok(false)
}

/// Receipt and replay marker, or the exact RFC 9457 error.
pub type Reply = Result<(String, bool), (u16, String, String)>;

/// Host-specific transport and transaction probes.
#[expect(
    async_fn_in_trait,
    reason = "Local futures borrow the native writer and PG pool in integration tests"
)]
pub trait Host {
    /// Dispatch through the trusted branch.
    async fn send(&self, sandbox: bool, c: Call) -> Reply;
    /// Read via SemanticQuery.
    async fn query(&self, sandbox: bool, key: &str, v: Value) -> Res<Value>;
    /// Query scoped persistence with org and sandbox bound.
    async fn rows(&self, sandbox: bool, sql: &str) -> Res<Vec<String>>;
    /// Barrier-coordinated writers.
    async fn race(&self, sandbox: bool, a: Call, b: Call) -> Res<(Reply, Reply)>;
    /// Fail between staging and commit.
    async fn interrupt(&self, sandbox: bool, c: Call) -> Res;
    /// Replace all connections.
    async fn reopen(&mut self) -> Res;
}

/// Expected scoped parent keys, in column order.
pub const PARENTS: [&str; 2] = [
    "studio_schema_head:org_id,is_sandbox,module_key,revision_id>studio_schema_revision:org_id,is_sandbox,module_key,revision_id",
    "studio_schema_revision:org_id,is_sandbox,module_key,parent_revision_id>studio_schema_revision:org_id,is_sandbox,module_key,revision_id",
];
/// Studio tables compared across installations.
pub const TABLES: &str = "('studio_schema_revision','studio_schema_head','studio_index_job','cst_record','cst_module_link','studio_promote_run','ext_physical_name_map')";
/// Scoped movement for a reference on the live record.
pub const POSTED: &str = "INSERT INTO cst_reg_movements(org_id,is_sandbox,id,record_id,register_key,economic_date,dimensions_json,resources_json) VALUES($1,FALSE,'cst_00000000000000000000000077','cst_00000000000000000000000010','usage','2026-03-01','{}','{}')";
/// Before the source posts, the edge alone is not evidence of posting.
pub const EDGE: &str = "INSERT INTO cst_ref_edges(org_id,is_sandbox,source_id,field_key,target_entity,target_id) VALUES($1,FALSE,'cst_00000000000000000000000010','related','acme.fleet.vehicle','cst_00000000000000000000000010')";
/// Stable branch identity and module.
pub const MODULE: &str = "acme.fleet";
/// First signed revision, deliberately the same identity on both branches.
pub const ONE: &str = "cst_00000000000000000000000001";
const TWO: &str = "cst_00000000000000000000000002";
const AGAIN: &str = "cst_00000000000000000000000003";
const THREE: &str = "cst_00000000000000000000000004";
const HASHES: [&str; 3] = [
    "sha256:54d3f168c8087d83b74c33ed6b8daa3dbed953e50ca12b63101bc28cd95ea9ff",
    "sha256:0ddbd12b928e03b54d8051e6b44b273e5d2b74d5bb9d1d8590df064d72670f9e",
    "sha256:1c4299d34a609646e772233507a6a11fdf7e39a78eb5c2d36b1f7a22697ecf69",
];
const PUBLISH: &str = "studio.schema.publish";
const CONFLICT: &str = "aifina.studio.head_conflict";
const INVALID: &str = "axioma.validation.invalid_payload";
const HEAD: &str = "studio.schema.active";
const RECORD: &str = "studio.record";

fn call(sb: bool, key: &'static str, tag: &str, v: Value) -> Call {
    Call::new(key, &format!("studio-{sb}-{tag}"), v)
}
fn publish(sb: bool, tag: &str, g: i64, id: &str, b: Value) -> Call {
    call(
        sb,
        PUBLISH,
        tag,
        json!({"moduleKey":b["moduleKey"],"revisionId":id,"expectedGeneration":g,"isSandbox":sb,"bundle":b}),
    )
}
fn rollback(sb: bool, g: i64) -> Call {
    call(
        sb,
        "studio.schema.rollback",
        &format!("rollback-{g}"),
        json!({"moduleKey":MODULE,"revisionId":ONE,"expectedGeneration":g,"isSandbox":sb}),
    )
}
/// Valid original envelope for replay and branch denial probes.
pub fn first(sb: bool) -> Res<Call> {
    Ok(publish(sb, "first", 0, ONE, sign(fleet(MODULE, 1, 1)?)?))
}
fn accepted(reply: Reply) -> Res<String> {
    let (id, replay) = reply.map_err(|e| format!("{e:?}"))?;
    CommandReceiptId::parse(&id)?;
    assert!(!replay);
    Ok(id)
}
/// A second module can use the remaining 24 widgets with a distinct binding.
pub fn additive(sb: bool) -> Res<Call> {
    let mut ast = fleet("acme.dispatch", 1, 24)?;
    ast["moduleLinks"][0]["module_link"]["field"] = "another".into();
    Ok(publish(sb, "additional", 0, TWO, sign(ast)?))
}
/// Verify the exact rejection without discarding the diagnostic.
pub fn denied(reply: Reply, status: u16, code: &str) -> Res<String> {
    let (s, c, d) = reply.err().ok_or("command succeeded")?;
    assert_eq!((s, c.as_str()), (status, code), "{d}");
    Ok(d)
}

fn record(sb: bool) -> (&'static str, &'static str, &'static str) {
    if sb {
        (
            "cst_00000000000000000000000020",
            "cst_00000000000000000000000021",
            "TEST-25",
        )
    } else {
        (
            "cst_00000000000000000000000010",
            "cst_00000000000000000000000011",
            "LIVE-17",
        )
    }
}
/// Populate both scopes before upgrading the database.
pub async fn populate(h: &impl Host) -> Res {
    for sb in [false, true] {
        accepted(h.send(sb, first(sb)?).await)?;
        let (id, link, plate) = record(sb);
        let entity = "acme.fleet.vehicle";
        let endpoint = json!({"entity":entity,"id":id});
        for (key, tag, body) in [
            (
                "studio.record.create",
                "vehicle",
                json!({"id":id,"entityKey":entity,"data":{"plate_no":plate}}),
            ),
            (
                "studio.link.create",
                "link",
                json!({"id":link,"source":endpoint,"target":endpoint,"linkName":"related"}),
            ),
        ] {
            accepted(h.send(sb, call(sb, key, tag, body)).await)?;
        }
        check(h, sb, 1, ONE).await?;
    }
    Ok(())
}

fn content(jcs: &str, version: usize) -> Res {
    let mut ast: Value = serde_json::from_str(jcs)?;
    // Independently computed SHA-256 over the full signed bytes, including attestation.
    use sha2::{Digest, Sha256};
    const SIGNED: [&str; 3] = [
        "b1ec5da9366d00ed74066d579cab9e69fa41dec8af85505159a7e0f8e8550b7c",
        "a4e7b9a4bd43a377f61e98eee5bdd315852891a2dfde665c883ca9bc069c557a",
        "52d787bd96a04770bd1d9fe02ca6de707aee318b9275166cc6152589a839991f",
    ];
    assert_eq!(
        hex::encode(Sha256::digest(jcs.as_bytes())),
        SIGNED[version - 1]
    );
    let digest = HASHES[version - 1];
    let att = ast["publishGates"]
        .as_object_mut()
        .ok_or("gates")?
        .remove("attestation")
        .ok_or("attestation")?;
    assert_eq!(att["bundleAstSha256"], digest);
    assert_eq!(format!("sha256:{}", jcs_sha256_hex(&ast)?), digest);
    assert_eq!(ast["catalogs"][0]["fields"][0]["irUid"], PLATE);
    assert_eq!(
        ast["keyLedger"]["entries"][PLATE]["symbol"],
        if version == 1 {
            "plate_no"
        } else {
            "reg_plate"
        }
    );
    Ok(())
}
const HISTORY: &str = "SELECT revision_id||'|'||COALESCE(parent_revision_id,'')||'|'||bundle_ast_sha256||'|'||bundle_jcs FROM studio_schema_revision WHERE org_id=$1 AND is_sandbox=$2 ORDER BY revision_id";
const HEADS: &str = "SELECT module_key||'|'||generation||'|'||revision_id FROM studio_schema_head WHERE org_id=$1 AND is_sandbox=$2";
const JOBS: &str = "SELECT entity_key||'|'||field_key||'|'||build_state FROM studio_index_job WHERE org_id=$1 AND is_sandbox=$2 ORDER BY field_key";
const LINKS: &str = "SELECT id||'|'||source_entity||'|'||source_id||'|'||link_name||'|'||target_entity||'|'||target_id FROM cst_module_link WHERE org_id=$1 AND is_sandbox=$2";

async fn check(h: &impl Host, sb: bool, g: i64, id: &str) -> Res {
    let head = h.query(sb, HEAD, json!({"moduleKey":MODULE})).await?;
    assert_eq!(head["revisionId"], id);
    assert_eq!(head["generation"], g);
    assert_eq!(head["isSandbox"], sb);
    content(
        head["bundleJcs"].as_str().ok_or("head")?,
        match id {
            ONE => 1,
            THREE => 3,
            _ => 2,
        },
    )?;
    assert_eq!(h.rows(sb, HEADS).await?, [format!("acme.fleet|{g}|{id}")]);
    let mut history = vec![(ONE, "", 1)];
    let mut jobs = vec!["acme.fleet.vehicle|plate_no|QUEUED_CONCURRENTLY"];
    if g >= 2 {
        history.push((TWO, ONE, 2));
        jobs.push("acme.fleet.vehicle|reg_plate|QUEUED_CONCURRENTLY");
    }
    if g >= 4 {
        history.push((AGAIN, ONE, 2));
    }
    if id == THREE {
        history.push((THREE, AGAIN, 3));
    }
    let rows = h.rows(sb, HISTORY).await?;
    assert_eq!(rows.len(), history.len());
    for (row, (rev, parent, version)) in rows.iter().zip(history) {
        let prefix = format!("{rev}|{parent}|{}|", HASHES[version - 1]);
        content(
            row.strip_prefix(&prefix)
                .ok_or("revision or parent mismatch")?,
            version,
        )?;
    }
    assert_eq!(h.rows(sb, JOBS).await?, jobs);
    let (record_id, link, plate) = record(sb);
    assert_eq!(
        h.query(sb, RECORD, json!({"id":record_id})).await?,
        json!({"plate_no":plate})
    );
    assert_eq!(
        h.query(!sb, RECORD, json!({"id":record_id})).await?,
        Value::Null
    );
    assert_eq!(
        h.rows(sb, LINKS).await?,
        [format!(
            "{link}|acme.fleet.vehicle|{record_id}|related|acme.fleet.vehicle|{record_id}"
        )]
    );
    Ok(())
}

/// A posted target cannot be renamed away. The exact same edit is valid before posting.
pub fn rename_target() -> Res<Call> {
    let mut ast = fleet(MODULE, 2, 1)?;
    ast["catalogs"][0]["key"] = "asset".into();
    ast["keyLedger"]["entries"]["01963a90-1100-7000-8000-000000000001"]["symbol"] = "asset".into();
    ast["moduleLinks"] = json!([]);
    ast["pages"][0]["ui_nodes"][0]["children"] = json!([{"component":"AfKpi"}]);
    Ok(publish(false, "rename-target", 1, TWO, sign(ast)?))
}

async fn negatives(h: &impl Host, sb: bool) -> Res {
    denied(
        h.send(sb, first(!sb)?).await,
        403,
        "axioma.studio.scope_denied",
    )?;
    for (tag, status, code) in [
        ("reused", 409, CONFLICT),
        ("path", 422, "axioma.studio.xpath_patch_forbidden"),
        ("cycle", 422, "IR_CYCLE_ALL_REQUIRED"),
        ("uid", 400, INVALID),
        ("kind", 422, "IR_KIND_CHANGE_REQUIRES_NEW_UID"),
        ("digest", 422, "IR_BUNDLE_DIGEST_MISMATCH"),
        ("signature", 400, INVALID),
        ("binding", 422, "aifina.studio.invalid_revision"),
        ("budget", 400, INVALID),
    ] {
        let mut b = match tag {
            "binding" => fleet("acme.dispatch", 1, 1)?,
            "budget" => fleet("acme.dispatch", 1, 25)?,
            _ => fleet(MODULE, 2, 1)?,
        };
        match tag {
            "cycle" => {
                let f = &mut b["catalogs"][0]["fields"][0];
                f["kind"] = "ref_ulid".into();
                f["refTarget"] = "acme.fleet.vehicle".into();
            }
            "path" => b["moduleLinks"][0]["slot"] = "/system/roles".into(),
            "kind" => b["keyLedger"]["entries"][PLATE]["kind"] = "document".into(),
            "uid" => b["keyLedger"]["entries"][PLATE]["symbol"] = "wrong".into(),
            "budget" => b["moduleLinks"][0]["module_link"]["field"] = "another".into(),
            _ => (),
        }
        let mut b = sign(b)?;
        if tag == "digest" {
            b["title"] = "tampered".into();
        }
        if tag == "signature" {
            b["publishGates"]["attestation"]["signatureEd25519"] = STANDARD.encode([0; 64]).into();
        }
        let generation = i64::from(b["moduleKey"] == MODULE);
        let rev = if tag == "reused" { ONE } else { TWO };
        let detail = denied(
            h.send(sb, publish(sb, tag, generation, rev, b)).await,
            status,
            code,
        )?;
        if tag == "binding" {
            assert_eq!(detail, "duplicate slot binding");
        }
        check(h, sb, 1, ONE).await?;
    }
    Ok(())
}

/// Compare serial, interrupted and competing writes with an independent history oracle.
pub async fn exercise(h: &mut impl Host) -> Res {
    assert_eq!(
        denied(h.send(false, rename_target()?).await, 400, INVALID)?,
        "IR_REFERENCE_LOCK"
    );
    let mut winners = vec![];
    for sb in [false, true] {
        check(h, sb, 1, ONE).await?;
        negatives(h, sb).await?;
        let second = publish(sb, "second", 1, TWO, sign(fleet(MODULE, 2, 1)?)?);
        h.interrupt(sb, second.clone()).await?;
        check(h, sb, 1, ONE).await?;
        h.reopen().await?;
        check(h, sb, 1, ONE).await?;
        let receipt = accepted(h.send(sb, second.clone()).await)?;
        check(h, sb, 2, TWO).await?;
        accepted(h.send(sb, rollback(sb, 2)).await)?;
        check(h, sb, 3, ONE).await?;
        assert_eq!(h.send(sb, second).await, Ok((receipt, true)));
        check(h, sb, 3, ONE).await?;
        accepted(
            h.send(
                sb,
                publish(sb, "again", 3, AGAIN, sign(fleet(MODULE, 2, 1)?)?),
            )
            .await,
        )?;
        check(h, sb, 4, AGAIN).await?;
        let a = publish(sb, "third", 4, THREE, sign(fleet(MODULE, 3, 1)?)?);
        let b = rollback(sb, 4);
        let (left, right) = h.race(sb, a.clone(), b.clone()).await?;
        let (id, winner, loser, receipt, loss) = if left.is_ok() {
            (THREE, a, b, accepted(left)?, right)
        } else {
            (ONE, b, a, accepted(right)?, left)
        };
        denied(loss, 409, CONFLICT)?;
        // Discard the response, tear down every connection, then retry both attempts.
        h.reopen().await?;
        check(h, sb, 5, id).await?;
        assert_eq!(h.send(sb, winner).await, Ok((receipt, true)));
        denied(h.send(sb, loser).await, 409, CONFLICT)?;
        check(h, sb, 5, id).await?;
        eprintln!("sandbox={sb} generation=5 winner={id}");
        winners.push((sb, id));
    }
    for (sb, id) in winners {
        check(h, sb, 5, id).await?;
    }
    Ok(())
}
