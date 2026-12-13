//! Workbench recovery over the production sqlite command host.
#![forbid(unsafe_code)]
#[expect(
    unused_macros,
    reason = "Typed receipts and repository reads retain the full error contract"
)]
#[path = "support/journal_host.rs"]
mod journal_host;
include!("support/primary_sqlite.rs");
use aifina_core::{CommandReceiptId, ProblemDetails};
use aifina_docs::workbench::{Edit, PendingPosts};
use aifina_ports::{QueryRequest, SemanticQuery};
use aifina_testkit::{
    license::{signed_license, test_signing_key},
    workbench_receipts_scenario as scenario,
};

async fn start() -> Res<(tempfile::TempDir, Native)> {
    let (root, dir, seal, org, init) = initialize().await?;
    let native = Native {
        org,
        core: Some(init.core),
        dir,
        seal,
    };
    let (host, _, _, ctx) = native.handle().settlement_ports();
    let tx = host.begin_immediate_write().await?;
    organization(tx.conn()?, &native.org, &ctx?.tenant_id)?;
    tx.conn()?.execute_batch(&seed(&native.org))?;
    tx.commit()?;
    Ok((root, native))
}

async fn isolation(h: &Native, posted: bool) -> Res {
    let (host, bus, reads, ctx) = h.handle().settlement_ports();
    let owner = ctx?;
    let before = h.rows(Native::RECEIPTS).await?;
    let request = |key: &str, id: &str| QueryRequest {
        view_key: key.into(),
        filters: json!({"id":id}),
        cursor: None,
        limit: 3,
    };
    for tenant in [owner.tenant_id.clone(), TenantId::generate()] {
        let mut peer = owner.clone();
        peer.org_id = OrgId::generate();
        peer.tenant_id = tenant;
        let tx = host.begin_immediate_write().await?;
        organization(tx.conn()?, &peer.org_id, &peer.tenant_id)?;
        tx.conn()?.execute_batch(&foreign(&peer.org_id))?;
        tx.commit()?;
        let key = if posted {
            "docs.workbench.journal"
        } else {
            scenario::DRAFTS
        };
        let filter = if posted { DOC } else { "" };
        let control = reads.execute(&owner, request(key, filter)).await?.data;
        let scoped = reads.execute(&peer, request(key, filter)).await?.data;
        if posted {
            aifina_core::JournalEntryId::parse(
                control["journalEntryId"].as_str().ok_or("journal")?,
            )?;
            assert_eq!(scoped, json!({"journalEntryId":null}));
        } else {
            assert_eq!(control["items"][0]["id"], DOC);
            assert_eq!(scoped, json!({"items":[]}));
        }
        let mut wrong = envelope(&peer.org_id, stock()?)?;
        wrong.payload_jcs = "invalid".into();
        let problem = dispatch_command(h.handle(), wrong)
            .await
            .err()
            .ok_or("wrong organization")?;
        assert_eq!(
            (problem.status, problem.code.as_str()),
            (403, "aifina.auth.org_mismatch")
        );
        let c = stock()?;
        let attempt = aifina_ports::CommandEnvelope {
            command_key: c.key.into(),
            idempotency_key: c.idempotency,
            payload: c.body,
        };
        let unlicensed = bus
            .dispatch(&peer, attempt.clone())
            .await
            .err()
            .ok_or("unlicensed peer")?;
        assert_eq!(
            (unlicensed.status, unlicensed.code.as_str()),
            (402, "aifina.license.read_only_grace_expired")
        );
        // License the peer before probing the document scope on the same writer.
        peer.correlation_id = CommandReceiptId::generate();
        let admitted = bus
            .dispatch(
                &peer,
                aifina_ports::CommandEnvelope {
                    command_key: "lic.envelope.override".into(),
                    idempotency_key: format!("license-{}", peer.org_id),
                    payload: serde_json::from_str(&signed_license(&test_signing_key())?)?,
                },
            )
            .await?;
        assert!(!admitted.idempotency_replayed);
        peer.correlation_id = CommandReceiptId::generate();
        let denied = bus
            .dispatch(&peer, attempt)
            .await
            .err()
            .ok_or("unowned draft")?;
        assert_eq!(
            (denied.status, denied.code.as_str()),
            (409, scenario::CONFLICT)
        );
        let tx = host.begin_immediate_write().await?;
        assert!(read(tx.conn()?, Native::RECEIPTS, &peer.org_id)?.is_empty());
        assert_eq!(read(tx.conn()?, Native::RECEIPTS, &owner.org_id)?, before);
        tx.commit()?;
    }
    Ok(())
}

async fn recover(h: &mut Native, path: &std::path::Path) -> Res {
    let id = DocumentId::parse(DOC)?;
    assert!(
        !h.send(scenario::create()?)
            .await
            .map_err(|e| format!("{e:?}"))?
            .1
    );
    h.install().await?;
    isolation(h, false).await?;
    let (_, bus, reads, ctx) = h.handle().settlement_ports();
    let mut ctx = ctx?;
    let page = reads
        .execute(
            &ctx,
            QueryRequest {
                view_key: scenario::DRAFTS.into(),
                filters: json!({"id":""}),
                cursor: None,
                limit: 3,
            },
        )
        .await?
        .data;
    let edit = Edit::capture(scenario::edited(&page, &h.org)?, Some(0), [1, 3]);
    let mut pending = PendingPosts::new(&h.org);
    assert!(pending.submit(edit)?);
    let rejected = pending.command(&id)?;
    let bad_key = rejected.idempotency_key.to_owned();
    let wire = dispatch_command(
        h.handle(),
        envelope(
            &h.org,
            Call {
                key: "docs.post_primary",
                body: rejected.payload.to_owned(),
                idempotency: bad_key.to_owned(),
            },
        )?,
    )
    .await
    .err()
    .ok_or("editable")?;
    assert_eq!(
        (wire.status, wire.code.as_str(), wire.r#type.as_str()),
        (
            422,
            "aifina.validation.invalid_payload",
            "urn:axioma:problem:validation:invalid-payload"
        )
    );
    assert_eq!(wire.field_errors.len(), 1);
    assert_eq!(wire.field_errors[0].field_pointer, scenario::POINTER);
    assert_eq!(wire.field_errors[0].code, "invalid_dimension");
    let problem: ProblemDetails = bus
        .dispatch(&ctx, rejected)
        .await
        .err()
        .ok_or("same rejection")?;
    assert_eq!(problem.instance.as_deref(), Some(wire.instance.as_str()));
    let edit = pending.reject(&id, &problem).ok_or("lost edit")?;
    assert_eq!((edit.ocr_index, edit.selection), (Some(0), [1, 3]));
    scenario::unchanged(h).await?;
    let fixed = scenario::correct(edit.draft().to_owned(), &bad_key)?;
    ctx.correlation_id = CommandReceiptId::parse(fixed["cmdId"].as_str().ok_or("id")?)?;
    assert!(pending.submit(Edit::capture(fixed, Some(0), [1, 3]))?);
    std::fs::write(path, pending.checkpoint()?)?;
    drop((pending, reads));
    h.reopen().await?;
    let pending = PendingPosts::resume(&h.org, &std::fs::read_to_string(path)?)?;
    let attempt = pending.command(&id)?;
    h.interrupt(Call {
        key: "docs.post_primary",
        body: attempt.payload,
        idempotency: attempt.idempotency_key,
    })
    .await?;
    drop(pending);
    h.reopen().await?;
    scenario::unchanged(h).await?;
    let pending = PendingPosts::resume(&h.org, &std::fs::read_to_string(path)?)?;
    let (_, bus, _, _) = h.handle().settlement_ports();
    let post = pending.command(&id)?;
    let key = post.idempotency_key.to_owned();
    let first = bus.dispatch(&ctx, post).await?;
    assert_eq!(first.cmd_receipt_id, ctx.correlation_id);
    assert!(!first.idempotency_replayed);
    drop((pending, first));
    h.reopen().await?;
    let mut restored = PendingPosts::resume(&h.org, &std::fs::read_to_string(path)?)?;
    let (host, bus, _, ctx) = h.handle().settlement_ports();
    let replay = bus.dispatch(&ctx?, restored.command(&id)?).await?;
    assert!(replay.idempotency_replayed);
    assert_eq!(key, format!("post-{}", replay.cmd_receipt_id));
    assert!(restored.acknowledge(&id, &replay));
    assert!(!restored.acknowledge(&id, &replay));
    scenario::outcome(h, replay.cmd_receipt_id.as_str(), &key).await?;
    let tx = host.begin_immediate_write().await?;
    catalog(tx.conn()?)?;
    tx.commit()?;
    Ok(())
}

#[tokio::test]
async fn encrypted_reconciliation_and_organization_scope() -> Res {
    let (root, mut h) = start().await?;
    let tx = h
        .handle()
        .settlement_ports()
        .0
        .begin_immediate_write()
        .await?;
    let fresh = catalog(tx.conn()?)?;
    tx.commit()?;
    upgrade(fresh).await?;
    recover(&mut h, &root.path().join("checkpoint.jcs")).await?;
    h.close().await?;
    let (_serial, mut clean) = start().await?;
    let expected = scenario::exercise(&mut clean, false).await?;
    clean.close().await?;
    let (_raced, mut raced) = start().await?;
    let actual = scenario::exercise(&mut raced, true).await?;
    assert_eq!(actual, expected);
    isolation(&raced, true).await?;
    raced.close().await?;
    eprintln!("SQLite3MC serial = concurrent {actual}");
    Ok(())
}
