//! Encrypted scenario upgrade, native scope binding and writer exclusion.
#![forbid(unsafe_code)]
#[path = "../../aifina-api/tests/support/scenario_bank.rs"]
mod bank;
#[expect(
    unused_macros,
    reason = "The native assertions require the full receipt and error DTOs"
)]
#[path = "support/journal_host.rs"]
mod journal_host;
use aifina_client_bridge::api::*;
use aifina_core::{OrgId, TenantCtx, TenantId};
use aifina_ports::{CommandEnvelope, QueryRequest, SemanticQuery};
use aifina_store_sqlite::{
    adapters::{agent_events, apply_data_plane_migrations, scenario},
    rusqlite::{Connection, ffi::SQLITE_CONSTRAINT_FOREIGNKEY, params_from_iter},
};
use aifina_testkit::{document_scenario::Call, journal_fixture::cash_and_receivable_accounts};
use bank::*;
use serde_json::json;
use std::time::Duration;

type Core = flutter_rust_bridge::RustOpaqueNom<AifinaLocalCore>;
type ForeignKey = (String, String, String, String, String);

fn catalog(db: &Connection) -> Check<Vec<ForeignKey>> {
    assert!(db.query_row("PRAGMA foreign_keys", [], |r| r.get::<_, bool>(0))?);
    assert!(!db.prepare("PRAGMA foreign_key_check")?.exists([])?);
    let mut keys = Vec::new();
    for table in TABLES {
        let pk = db
            .prepare("SELECT name FROM pragma_table_info(?1) WHERE pk>0 ORDER BY pk")?
            .query_map([table], |r| r.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        assert_eq!(pk, ["org_id", "id"]);
        let mut stmt = db.prepare(&format!("PRAGMA foreign_key_list({table})"))?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, String>(6)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        for pair in rows.chunks(2) {
            assert_eq!(pair.len(), 2);
            let (a, b) = (&pair[0], &pair[1]);
            assert_eq!((a.0, a.1, b.1), (b.0, 0, 1));
            assert_eq!(a.2, b.2);
            assert_eq!(
                (a.3.as_str(), a.4.as_str(), b.4.as_str()),
                ("org_id", "org_id", "id")
            );
            keys.push((
                table.to_owned(),
                b.3.to_owned(),
                b.2.to_owned(),
                b.5.to_owned(),
                b.6.to_owned(),
            ));
        }
    }
    keys.sort();
    for (t, col, parent) in FKS {
        assert!(keys.contains(&(
            t.into(),
            col.into(),
            parent.into(),
            "NO ACTION".into(),
            "NO ACTION".into()
        )));
    }
    assert_eq!(keys.len(), FKS.len());
    for (table, name, columns) in [
        (TABLES[1], "agt_step_key_uq", "org_id,idempotency_key"),
        (TABLES[1], "agt_step_receipt_uq", "org_id,receipt_id"),
        (
            TABLES[3],
            "org_memory_pattern_uq",
            "org_id,account_id,party_id,purpose_key,category",
        ),
    ] {
        let got:String=db.query_row("SELECT group_concat(i.name,',' ORDER BY i.seqno) FROM pragma_index_list(?1) l JOIN pragma_index_info(l.name) i WHERE l.name=?2 AND l.[unique]=1 AND l.partial=0",[table,name],|r|r.get(0))?;
        assert_eq!(got, columns);
    }
    Ok(keys)
}

async fn inspect(core: &Core, b: &Batch, keys: &[&str]) -> Check<Vec<Effect>> {
    let (host, _, _, _) = core.settlement_ports();
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    let progress = db
        .prepare(PROGRESS)?
        .query_map([ORG, RUN], |r| Progress::try_from(r))?
        .collect::<Result<Vec<_>, _>>()?;
    let rows = db
        .prepare(EFFECTS)?
        .query_map([ORG, RUN], |r| Effect::try_from(r))?
        .collect::<Result<Vec<_>, _>>()?;
    verify(b, &progress, &rows, keys)?;
    let local:i64=db.query_row("SELECT count(*) FROM local_cmd_receipt l JOIN cmd_receipt c
       ON (l.org_id,l.cmd_receipt_id,l.idempotency_key,l.result_jcs)=(c.org_id,c.id,c.idempotency_key,c.result_json)
       WHERE l.org_id=?1 AND l.aggregate_id=?2 AND c.status_code=200",[ORG,RUN],|r|r.get(0))?;
    assert_eq!(local, i64::try_from(rows.len())?);
    tx.commit()?;
    Ok(rows)
}

fn cursor(org: &OrgId, key: &str, step: &str) -> Check<CommandEnvelopeDto> {
    let mut dto = journal_host::envelope(
        org,
        Call::new(
            scenario::EXECUTE,
            "execute",
            json!({"runId":RUN,"txId":step}),
        ),
    )?;
    dto.idempotency_key = key.into();
    Ok(dto)
}

async fn isolation(
    core: &Core,
    peer: &TenantCtx,
    other: &TenantCtx,
    rows: &[Effect],
    batch: &Batch,
) -> Check {
    let (host, bus, reads, ctx) = core.settlement_ports();
    let owner = ctx?;
    let digest_request = || QueryRequest {
        view_key: scenario::DIGEST.into(),
        filters: json!({"posted_on":"2026-03-15"}),
        cursor: None,
        limit: 10,
    };
    let page = reads.execute(&owner, digest_request()).await?;
    digest(&page.data, &owner.org_id, rows)?;
    let wrong = TenantCtx {
        tenant_id: other.tenant_id.to_owned(),
        ..owner.to_owned()
    };
    let err = reads
        .execute(&wrong, digest_request())
        .await
        .err()
        .ok_or("tenant bypass")?;
    assert_eq!(
        (err.status, err.code.as_str()),
        (403, "aifina.authz.access_denied")
    );
    for payload in [batch.signed.to_owned(), json!({})] {
        let err = bus
            .dispatch(
                &wrong,
                CommandEnvelope {
                    command_key: scenario::START.into(),
                    idempotency_key: rows[0].3.to_owned(),
                    payload,
                },
            )
            .await
            .err()
            .ok_or("foreign tenant reached a receipt")?;
        assert_eq!(
            (err.status, err.code.as_str()),
            (403, "aifina.authz.access_denied")
        );
    }
    for c in [peer, other] {
        let page = reads.execute(c, digest_request()).await?;
        digest(&page.data, &c.org_id, &[])?;
        let err = dispatch_command(core, cursor(&c.org_id, KEYS[0], NEXT)?)
            .await
            .err()
            .ok_or("foreign envelope")?;
        assert_eq!(
            (err.status, err.code.as_str()),
            (403, "aifina.auth.org_mismatch")
        );
        let tx = host.begin_immediate_write().await?;
        let db = tx.conn()?;
        let (account, party): (String, String) = db.query_row(
            "SELECT account_id,party_id FROM org_categorization_memory WHERE org_id=?1",
            [ORG],
            |r| r.try_into(),
        )?;
        let org = c.org_id.as_str();
        for (sql, params) in [
            (INSERT_RUN, vec![org, RUN]),
            (INSERT_STEP, vec![org, RUN, rows[0].2.as_str()]),
            (INSERT_MEMORY, vec![org, &party, &account]),
            (INSERT_TERMS, vec![org, &account]),
        ] {
            let err = db
                .execute(sql, params_from_iter(params))
                .err()
                .ok_or("cross-scope insert succeeded")?;
            assert_eq!(
                err.sqlite_error().map(|e| e.extended_code),
                Some(SQLITE_CONSTRAINT_FOREIGNKEY),
                "{sql}: {err}"
            );
        }
        // Isolate the foreign receipt FK from the scenario parent FK.
        db.execute(
            agent_events::SESSION,
            (org, c.session_id.as_str(), c.actor_id.as_str(), 1),
        )?;
        db.execute(
            &agent_events::RUN.replace('$', "?"),
            (
                org,
                LOCAL_RUN,
                c.session_id.as_str(),
                1,
                c.actor_id.as_str(),
            ),
        )?;
        db.execute(INSERT_RUN, [org, LOCAL_RUN])?;
        let err = db
            .execute(INSERT_STEP, [org, LOCAL_RUN, &rows[0].2])
            .err()
            .ok_or("foreign receipt accepted")?;
        assert_eq!(
            err.sqlite_error().map(|e| e.extended_code),
            Some(SQLITE_CONSTRAINT_FOREIGNKEY)
        );
        drop(tx);
    }
    Ok(())
}

async fn reopen(dir: &str, org: &OrgId, seal: &str) -> Check<Core> {
    Ok(open_local_core(
        dir.into(),
        org.to_string(),
        "in_memory_test".into(),
        KeystoreUnlockCredential::master_password("StoreTesting#2026!".into(), false),
        seal.into(),
    )
    .await?)
}

async fn race(core: &Core, org: &OrgId) -> Check<(&'static str, CommandReceiptDto)> {
    let barrier = tokio::sync::Barrier::new(2);
    let send = async |dto| {
        barrier.wait().await;
        dispatch_command(core, dto).await
    };
    let a = cursor(org, KEYS[0], NEXT)?;
    let b = cursor(org, KEYS[1], NEXT)?;
    assert_ne!(a.cmd_id, b.cmd_id);
    let (left, right) = tokio::time::timeout(Duration::from_secs(30), async {
        tokio::join!(send(a), send(b))
    })
    .await?;
    let (key, win, loss) = if left.is_ok() {
        (KEYS[0], left?, right)
    } else {
        (KEYS[1], right?, left)
    };
    let err = loss.err().ok_or("two native commits")?;
    assert_eq!(
        (err.status, err.code.as_str()),
        (422, "aifina.validation.invalid_payload")
    );
    assert!(!win.idempotency_replayed);
    assert_eq!(win.aggregate_id, RUN);
    Ok((key, win))
}

async fn same_key_race(core: &Core, org: &OrgId) -> Check<CommandReceiptDto> {
    let barrier = tokio::sync::Barrier::new(2);
    let send = async |dto| {
        barrier.wait().await;
        dispatch_command(core, dto).await
    };
    let a = cursor(org, SAME_KEY, THIRD)?;
    let b = cursor(org, SAME_KEY, THIRD)?;
    let (a_id, b_id) = (a.cmd_id.clone(), b.cmd_id.clone());
    assert_ne!(a_id, b_id);
    let (left, right) = tokio::time::timeout(Duration::from_secs(30), async {
        tokio::join!(send(a), send(b))
    })
    .await?;
    let (left, right) = (left?, right?);
    let (win, replay) = if !left.idempotency_replayed {
        (left, right)
    } else {
        (right, left)
    };
    assert!(!win.idempotency_replayed);
    assert!(replay.idempotency_replayed);
    assert!(win.cmd_receipt_id == a_id || win.cmd_receipt_id == b_id);
    assert_eq!(replay.cmd_receipt_id, win.cmd_receipt_id);
    assert_eq!(win.aggregate_id, RUN);
    assert_eq!(replay.aggregate_id, RUN);
    assert_eq!(replay.committed_at_utc_ms, win.committed_at_utc_ms);
    assert_eq!(replay.new_version, win.new_version);
    Ok(win)
}

#[tokio::test]
async fn encrypted_scenario_receipt_exclusion() -> Check {
    if !child("encrypted_scenario_receipt_exclusion")? {
        return Ok(());
    }
    let fresh = {
        let (_root, _dir, _seal, _org, init) = journal_host::initialize().await?;
        let tx = init
            .core
            .settlement_ports()
            .0
            .begin_immediate_write()
            .await?;
        let keys = catalog(tx.conn()?)?;
        tx.commit()?;
        shutdown_graceful(&init.core, 5000).await?;
        keys
    };
    let (_root, dir, seal, org, init) = journal_host::initialize_for(OrgId::parse(ORG)?).await?;
    let core = init.core;
    let (host, _, _, ctx) = core.settlement_ports();
    let owner = ctx?;
    let peer = TenantCtx {
        org_id: OrgId::generate(),
        ..owner.to_owned()
    };
    let other = TenantCtx {
        org_id: OrgId::generate(),
        tenant_id: TenantId::generate(),
        ..owner.to_owned()
    };
    let b = batch(&owner, false)?;
    {
        let tx = host.begin_immediate_write().await?;
        let db = tx.conn()?;
        db.execute_batch(PREDECESSOR)?;
        for c in [&owner, &peer, &other] {
            db.execute("INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings)
            VALUES(?1,?2,1,'Company','ZZ','USD','LEGAL_ENTITY',1,'ACTIVE','{}')",[c.org_id.as_str(),c.tenant_id.as_str()])?;
        }
        db.execute_batch(&cash_and_receivable_accounts(ORG, "USD"))?;
        for (sql, args) in &b.seed {
            db.execute(sql, params_from_iter(args))?;
        }
        tx.commit()?;
    }
    let dto = journal_host::envelope(
        &org,
        Call::new(scenario::START, "bank-start", b.signed.to_owned()),
    )?;
    let initial = dispatch_command(&core, dto).await?;
    assert!(!initial.idempotency_replayed);
    let first = inspect(&core, &b, &[]).await?;
    assert_eq!(initial.cmd_receipt_id, first[0].2);
    for _ in 0..2 {
        let tx = host.begin_immediate_write().await?;
        let db = tx.conn()?;
        apply_data_plane_migrations(db)?;
        assert_eq!(catalog(db)?, fresh);
        let credits:(i64,i64)=db.query_row("SELECT reserved_microcredits,captured_microcredits FROM agt_run WHERE org_id=?1 AND id=?2",[ORG,RUN],|r|r.try_into())?;
        assert_eq!(credits, (0, 0));
        tx.commit()?;
        assert_eq!(inspect(&core, &b, &[]).await?, first);
    }
    isolation(&core, &peer, &other, &first, &b).await?;
    shutdown_graceful(&core, 5000).await?;
    drop(core);

    let core = reopen(&dir, &org, &seal).await?;
    assert_eq!(inspect(&core, &b, &[]).await?, first);
    let (key, receipt) = race(&core, &org).await?;
    let second = inspect(&core, &b, &[key]).await?;
    assert_eq!(second[0], first[0]);
    assert_eq!(receipt.cmd_receipt_id, second[1].2);
    let same_receipt = same_key_race(&core, &org).await?;
    let saved = inspect(&core, &b, &[key, SAME_KEY]).await?;
    assert_eq!(saved[..2], second[..2]);
    assert_eq!(same_receipt.cmd_receipt_id, saved[2].2);
    shutdown_graceful(&core, 5000).await?;
    drop(core);

    let core = reopen(&dir, &org, &seal).await?;
    let tx = core.settlement_ports().0.begin_immediate_write().await?;
    assert_eq!(catalog(tx.conn()?)?, fresh);
    tx.commit()?;
    isolation(&core, &peer, &other, &saved, &b).await?;
    assert_eq!(inspect(&core, &b, &[key, SAME_KEY]).await?, saved);
    for (idemp, valid, expected) in [(key, NEXT, &receipt), (SAME_KEY, THIRD, &same_receipt)] {
        for step in [valid, FIRST, valid] {
            let result = dispatch_command(&core, cursor(&org, idemp, step)?).await;
            if step == valid {
                let replay = result?;
                assert!(replay.idempotency_replayed);
                assert_eq!(replay.cmd_receipt_id, expected.cmd_receipt_id);
                assert_eq!(replay.aggregate_id, RUN);
                assert_eq!(replay.committed_at_utc_ms, expected.committed_at_utc_ms);
            } else {
                let err = result.err().ok_or("changed cursor replayed")?;
                assert_eq!(
                    (err.status, err.code.as_str()),
                    (409, "aifina.idempotency.payload_mismatch")
                );
            }
            assert_eq!(inspect(&core, &b, &[key, SAME_KEY]).await?, saved);
        }
    }
    let mut late = cursor(&org, "resume-completed-pivot", THIRD)?;
    late.command_type = scenario::RESUME.into();
    let err = dispatch_command(&core, late)
        .await
        .err()
        .ok_or("reversed completed pivot")?;
    assert_eq!(
        (err.status, err.code.as_str()),
        (422, "aifina.validation.invalid_payload")
    );
    assert_eq!(inspect(&core, &b, &[key, SAME_KEY]).await?, saved);
    shutdown_graceful(&core, 5000).await?;
    Ok(())
}
