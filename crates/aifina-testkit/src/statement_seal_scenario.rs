//! Shared annual filing oracle. Fixtures contain only synthetic identities.
use crate::document_scenario::Call;
use aifina_core::{CommandReceiptId, ProblemDetails, TenantCtx, canonicalize_jcs_string};
use aifina_ports::{
    CommandBus, CommandEnvelope, CommandReceipt, CustodyBlobRef, FileCustodyPort, QueryRequest,
    SemanticQuery,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::sync::Barrier;

/// One error channel for the native and server drivers.
pub type Res<T = ()> = Result<T, Box<dyn std::error::Error>>;
/// Annual snapshot under test.
pub const ID: &str = "tax_01J00000000000000000000811";
const UNIT: &str = "tax_01J00000000000000000000412";
const NOTES: &[u8] = b"%PDF-1.7\nannual explanatory notes\n%%EOF";
const AUDIT: &[u8] = b"%PDF-1.7\nindependent audit\n%%EOF";
const GENERATE: &str = "tax.generate_bfo";
const SEAL: &str = "tax.seal_approved_bfo_year";
const INVALID: &str = "aifina.bfo.invalid_statement";
const PARTIAL: &str = "aifina.semantic.scope_partial_restricted";

fn sha(data: &[u8]) -> String {
    hex::encode(Sha256::digest(data))
}

mod corpus;
pub use corpus::*;
fn envelope(call: Call) -> CommandEnvelope {
    CommandEnvelope {
        command_key: call.key.into(),
        idempotency_key: call.idempotency,
        payload: call.body,
    }
}
fn selection() -> Value {
    json!({"year":2026,"filingUnitId":UNIT})
}
fn generate(full: bool) -> Call {
    let mut body = json!({"selection":selection(),"documentDate":"2027-03-15","snapshotId":ID,"notesSha256":sha(NOTES)});
    if full {
        body["auditSha256"] = json!(sha(AUDIT));
    }
    Call::new(GENERATE, "annual", body)
}
fn seal(key: &str) -> Call {
    Call::new(
        SEAL,
        key,
        json!({"snapshotId":ID,"ownersResolution":"Minutes 17"}),
    )
}
/// Reopen the last month using the epoch expected after approval.
pub fn reopen() -> Call {
    Call::new(
        "ledger.period.reopen",
        "reopen",
        json!({"bookCode":"RSBU","periodDate":"2026-12-01","expectedEpoch":4,"reason":"correction","approvalId":CommandReceiptId::from_parts(1,0,1)}),
    )
}
fn problem(e: ProblemDetails, status: u16, code: &str) {
    assert_eq!((e.status, e.code.as_str()), (status, code), "{e:?}");
}

/// Exercise missing evidence after the notes were already deposited.
pub async fn interrupt(
    c: &TenantCtx,
    bus: &dyn CommandBus,
    vault: &dyn FileCustodyPort,
    full: bool,
    missing: &str,
) -> Res {
    if full {
        problem(
            bus.dispatch(c, envelope(generate(false)))
                .await
                .err()
                .ok_or("audit required")?,
            422,
            INVALID,
        );
        vault
            .put_immutable_blob(&c.org_id, NOTES, "application/pdf", "notes")
            .await?;
    }
    problem(
        bus.dispatch(c, envelope(generate(full)))
            .await
            .err()
            .ok_or("custody interrupted")?,
        404,
        missing,
    );
    Ok(())
}

/// Deposit the missing document without changing the generation command.
pub async fn recover(c: &TenantCtx, vault: &dyn FileCustodyPort, full: bool) -> Res {
    if full {
        vault
            .put_immutable_blob(&c.org_id, NOTES, "application/pdf", "notes")
            .await?;
    }
    let bytes = if full { AUDIT } else { NOTES };
    assert_eq!(
        vault
            .put_immutable_blob(&c.org_id, bytes, "application/pdf", "restore")
            .await?
            .sha256_hex,
        sha(bytes)
    );
    Ok(())
}

/// Assert that a file-write interruption rolls back the staged snapshot.
pub async fn rollback(c: &TenantCtx, bus: &dyn CommandBus) -> Res {
    let e = bus
        .dispatch(c, envelope(generate(true)))
        .await
        .err()
        .ok_or("file persisted despite fault")?;
    assert!(e.detail.contains("interrupted annual file"), "{e:?}");
    problem(e, 500, "aifina.tax.storage_error");
    Ok(())
}

/// Stable identifiers for lost-response replay.
pub struct Receipts(CommandReceiptId, CommandReceiptId, &'static str);

/// Start independent sessions at a common barrier and check exactly one durable winner.
pub fn commit(
    c: &TenantCtx,
    full: bool,
    race: bool,
    send: impl Fn(&TenantCtx, CommandEnvelope) -> Result<CommandReceipt, ProblemDetails> + Sync,
) -> Res<Receipts> {
    let run = |calls: Vec<Call>| {
        let start = Barrier::new(calls.len());
        std::thread::scope(|scope| {
            let tasks = calls
                .into_iter()
                .map(|call| {
                    let mut ctx = c.clone();
                    ctx.correlation_id = CommandReceiptId::generate();
                    if call.key == "ledger.period.reopen" {
                        ctx.active_role_id = "chief_accountant".into();
                    }
                    let (send, start) = (&send, &start);
                    scope.spawn(move || {
                        start.wait();
                        send(&ctx, envelope(call))
                    })
                })
                .collect::<Vec<_>>();
            tasks
                .into_iter()
                .map(|t| t.join().map_err(|_| "writer thread"))
                .collect::<Result<Vec<_>, _>>()
        })
    };
    let mut outcomes = run(if race {
        vec![generate(full), generate(full)]
    } else {
        vec![generate(full)]
    })?;
    let first = outcomes.remove(0)?;
    assert_eq!(first.data["aggregateId"], ID);
    if race {
        let other = outcomes.remove(0)?;
        assert_ne!(other.idempotency_replayed, first.idempotency_replayed);
        assert_eq!(other.cmd_receipt_id, first.cmd_receipt_id);
    } else {
        assert!(!first.idempotency_replayed);
    }
    let mut results = run(if race {
        vec![seal("seal-a"), seal("seal-b"), reopen()]
    } else {
        vec![seal("seal-a")]
    })?;
    let mut winner = None;
    if race {
        let e = results
            .pop()
            .ok_or("reopen")?
            .err()
            .ok_or("no matching approval")?;
        assert!(
            matches!(
                e.code.as_str(),
                "aifina.ledger.invalid_period_transition" | "aifina.ledger.sealed_bfo_immutable"
            ),
            "{e:?}"
        );
        assert_eq!(e.status, 409);
    }
    for (result, key) in results.into_iter().zip(["seal-a", "seal-b"]) {
        match result {
            Ok(r) => {
                assert_eq!(r.data["aggregateId"], ID);
                assert!(!r.idempotency_replayed);
                assert!(winner.replace((r.cmd_receipt_id, key)).is_none());
            }
            Err(e) => problem(e, 409, INVALID),
        }
    }
    let (id, key) = winner.ok_or("no seal")?;
    Ok(Receipts(first.cmd_receipt_id, id, key))
}

/// Replayed and denied commands use the original keys, including on restricted sessions.
pub async fn replay(
    c: &TenantCtx,
    bus: &dyn CommandBus,
    query: &dyn SemanticQuery,
    other: &[TenantCtx],
    full: bool,
    receipts: &Receipts,
) -> Res {
    let source = || QueryRequest {
        view_key: "ru.bfo.annual_source".into(),
        filters: json!({"selection":selection(),"statutorySafe":true,"policy":"RejectOnPartial"}),
        cursor: None,
        limit: 1,
    };
    let read = query.execute(c, source()).await?.data;
    assert_eq!(
        read["currentPrincipal"][0],
        json!({"minor":"93008403","currency":"RUB"})
    );
    for (code, minor) in [
        ("4312", "300000000"),
        ("4221", "-122000000"),
        ("4111", "20000000"),
        ("2510", "10000000"),
        ("2530", "-2000000"),
        ("2400", "42000000"),
    ] {
        assert_eq!(
            read["movements"][code][0],
            json!({"minor":minor,"currency":"RUB"})
        );
    }
    for (call, id) in [
        (generate(full), &receipts.0),
        (seal(receipts.2), &receipts.1),
    ] {
        let r = bus.dispatch(c, envelope(call.clone())).await?;
        assert!(r.idempotency_replayed);
        assert_eq!(&r.cmd_receipt_id, id);
        let mut wrong = c.clone();
        wrong.tenant_id = other[1].tenant_id.clone();
        let code = if c.active_role_id == "standalone_owner" {
            "aifina.authz.access_denied"
        } else {
            // Paired RLS on reads, principal-bound admission before receipt replay.
            problem(
                query
                    .execute(&wrong, source())
                    .await
                    .err()
                    .ok_or("foreign tenant read")?,
                403,
                "axioma.authz.access_denied",
            );
            // Generation reads custody evidence before entering the command
            // transaction. Sealing reaches the write admission check directly.
            if call.key == GENERATE {
                "axioma.authz.access_denied"
            } else {
                "SEAT_LEASE_INVALID"
            }
        };
        problem(
            bus.dispatch(&wrong, envelope(call.clone()))
                .await
                .err()
                .ok_or("foreign tenant replay")?,
            403,
            code,
        );
        for sensitive in [false, true] {
            let mut denied = c.clone();
            denied.read_sensitive = sensitive;
            if sensitive {
                denied.visible_direction_ids.clear();
            }
            problem(
                query
                    .execute(&denied, source())
                    .await
                    .err()
                    .ok_or("partial read")?,
                403,
                PARTIAL,
            );
            problem(
                bus.dispatch(&denied, envelope(call.clone()))
                    .await
                    .err()
                    .ok_or("partial replay")?,
                403,
                PARTIAL,
            );
        }
    }
    for denied in other {
        problem(
            query
                .execute(denied, source())
                .await
                .err()
                .ok_or("foreign unit")?,
            422,
            INVALID,
        );
        problem(
            bus.dispatch(denied, envelope(seal("foreign")))
                .await
                .err()
                .ok_or("foreign seal")?,
            409,
            INVALID,
        );
    }
    let mut chief = c.clone();
    chief.active_role_id = "chief_accountant".into();
    problem(
        bus.dispatch(&chief, envelope(reopen()))
            .await
            .err()
            .ok_or("terminal")?,
        409,
        "aifina.ledger.sealed_bfo_immutable",
    );
    Ok(())
}

/// Snapshot input, digest, file content, file digest and file business key.
pub type Evidence = (String, String, Vec<u8>, String, String);
/// Literal predecessor identity and independently known payload.
pub fn history((input, hash, xml, digest, id): Evidence) {
    assert_eq!(input, "{}");
    assert_eq!(
        hash,
        "44136fa355b3678a1146ad16f7e8649e94fb4fc21fe77e8310c060f61caaff8a"
    );
    assert_eq!(xml, b"abc");
    assert_eq!(
        digest,
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert_eq!(id, "tax_01J00000000000000000000812");
}

/// Reopen immutable blobs and check each hold before any replay can reapply it.
pub async fn evidence(
    c: &TenantCtx,
    vault: &dyn FileCustodyPort,
    full: bool,
    (input, hash, xml, digest, id): &Evidence,
    locked: &str,
) -> Res<Vec<u8>> {
    aifina_core::TaxId::parse(id)?;
    let v: Value = serde_json::from_str(input)?;
    assert_eq!(canonicalize_jcs_string(&v)?, *input);
    assert_eq!(sha(input.as_bytes()), *hash);
    assert_eq!(sha(xml), *digest);
    assert_eq!(v["xmlSha256"], *digest);
    assert_eq!(v["request"]["snapshotId"], ID);
    for (code, amount) in [
        ("1100", "2953"),
        ("1200", "4570"),
        ("1400", "1093"),
        ("1500", "930"),
        ("2400", "420"),
        ("2510", "100"),
        ("2530", "-20"),
        ("4100", "200"),
        ("4200", "-1220"),
        ("4300", "3000"),
        ("4111", "200"),
        ("4221", "-1220"),
        ("4312", "3000"),
        ("1150", "2953"),
        ("1230", "590"),
        ("1250", "3980"),
        ("1300", "5500"),
        ("1310", "5000"),
        ("1340", "80"),
        ("1370", "420"),
        ("1420", "20"),
        ("1450", "1073"),
        ("1520", "930"),
        ("1600", "7523"),
        ("1700", "7523"),
        ("2500", "500"),
        ("3300", "5500"),
        ("4400", "1980"),
        ("4500", "3980"),
    ] {
        assert_eq!(v["lines"][code][0], amount, "{code}");
    }
    assert_eq!(v["lines"]["1250"], json!(["3980", "2000", "1000"]));
    let mut pdf = Vec::new();
    let mut hashes = vec![
        digest.to_owned(),
        v["pdfSha256"].as_str().ok_or("PDF")?.to_owned(),
        sha(NOTES),
    ];
    if full {
        hashes.push(sha(AUDIT));
    }
    for (index, h) in hashes.iter().enumerate() {
        let blob = CustodyBlobRef(format!("vault://sha256/{h}"));
        let bytes = vault.get_blob_stream(&c.org_id, &blob, None, None).await?;
        assert_eq!(sha(&bytes), *h);
        if index == 1 {
            assert!(bytes.starts_with(b"%PDF-"));
            pdf = bytes;
        }
        problem(
            vault
                .delete_blob(&c.org_id, &blob)
                .await
                .err()
                .ok_or("indefinite legal hold")?,
            423,
            locked,
        );
    }
    eprintln!("full={full} input={hash} xml={digest} pdf={}", sha(&pdf));
    Ok(pdf)
}
