//! Encrypted native primary posting, writer interruption and additive upgrade.
#![forbid(unsafe_code)]
#[expect(
    unused_macros,
    reason = "Typed receipts and repository reads retain the full error contract"
)]
#[path = "support/journal_host.rs"]
mod journal_host;
include!("support/primary_sqlite.rs");
use aifina_store_sqlite::adapters::tax;

async fn run(serial: Option<usize>) -> Res<(usize, String)> {
    let (_root, dir, seal, org, init) = initialize().await?;
    let mut native = Native {
        org,
        core: Some(init.core),
        dir,
        seal,
    };
    let (host, _, _, ctx) = native.handle().settlement_ports();
    let ctx = ctx?;
    let peers = [
        (OrgId::generate(), ctx.tenant_id.clone()),
        (OrgId::generate(), TenantId::generate()),
    ];
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    organization(db, &ctx.org_id, &ctx.tenant_id)?;
    db.execute_batch(&seed(&ctx.org_id))?;
    for (id, tenant) in &peers {
        organization(db, id, tenant)?;
        db.execute_batch(&foreign(id))?;
    }
    let fresh = catalog(db)?;
    tx.commit()?;
    if serial.is_none() {
        upgrade(fresh).await?;
    }
    let observation = exercise(&mut native, serial).await?;
    let (host, _, _, ctx) = native.handle().settlement_ports();
    let ctx = ctx?;
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    catalog(db)?;
    let before = read(db, GRAPH, &ctx.org_id)?;
    for (org, tenant) in peers {
        let mut peer = ctx.clone();
        peer.org_id = org;
        peer.tenant_id = tenant;
        let control = tax::query(db, &ctx, "docs.primary", &json!({"id":DOC}), 0)?;
        assert_eq!(control.data["header"]["id"], DOC);
        let missing = tax::query(db, &peer, "docs.primary", &json!({"id":DOC}), 0)
            .err()
            .ok_or("foreign read")?;
        assert_eq!(
            (missing.status, missing.code.as_str()),
            (404, "aifina.resource.not_found")
        );
        let err = tax::command(
            db,
            &peer,
            "docs.post_primary",
            &stock()?.body,
            "foreign-post",
            0,
        )
        .expect_err("foreign post");
        assert_eq!(
            (err.status, err.code.as_str()),
            (409, "aifina.ledger.draft_revision_conflict")
        );
        assert!(read(db, GRAPH, &peer.org_id)?.is_empty());
        assert_eq!(read(db, GRAPH, &ctx.org_id)?, before);
    }
    let err=db.execute("INSERT INTO doc_primary_cash(org_id,id,agreement_id) VALUES(?1,?2,'ctr_00000000000000000000000099')",[ctx.org_id.as_str(),DOC]).expect_err("foreign contract");
    assert_eq!(
        err.sqlite_error().map(|e| e.extended_code),
        Some(rusqlite::ffi::SQLITE_CONSTRAINT_FOREIGNKEY)
    );
    tx.commit()?;
    native.close().await?;
    Ok(observation)
}

#[tokio::test]
async fn encrypted_posting_survives_interrupted_writer_and_reopen() -> Res {
    let raced = run(None).await?;
    let serial = run(Some(raced.0)).await?;
    assert_eq!(serial, raced);
    eprintln!("SQLite serial = concurrent {raced:?}");
    Ok(())
}
