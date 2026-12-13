//! Native statement commands, model faults and encrypted restart.
#[path = "../../aifina-api/tests/support/classifier_cases.rs"]
mod classifier_cases;
#[path = "../../aifina-api/tests/support/classifier_sources.rs"]
mod classifier_sources;
#[path = "support/encrypted_connection.rs"]
mod encrypted_connection;
#[macro_use]
#[path = "support/journal_host.rs"]
mod journal_host;
use aifina_client_bridge::api::*;
use aifina_core::{OrgId, TenantId, canonicalize_jcs_string};
use aifina_store_sqlite::{
    engines::bank::statement::{CATEGORIZE, TRANSACTIONS},
    rusqlite::{Connection, Transaction, TransactionBehavior},
};
use aifina_testkit::document_scenario::Call;
use classifier_cases::*;
use classifier_sources::*;
use encrypted_connection::with_encrypted_conn;
use journal_host::*;
use serde_json::{Value, json};
use std::path::Path;
const PASSWORD: &str = "StoreTesting#2026!";

fn writer(dir: &str, f: impl FnOnce(&Connection) -> Check) -> Check {
    Ok(with_encrypted_conn(Path::new(dir), |db| {
        let run = || -> Check {
            let tx = Transaction::new_unchecked(db, TransactionBehavior::Immediate)?;
            f(&tx)?;
            tx.commit()?;
            Ok(())
        };
        run().map_err(|e| e.to_string())
    })?)
}

fn categorize(org: &OrgId, n: u8) -> Check<CommandEnvelopeDto> {
    Ok(envelope(
        org,
        Call::new(
            CATEGORIZE,
            &format!("classifier-{n}"),
            json!({"txId":tx(n)}),
        ),
    )?)
}

fn refused(result: Result<CommandReceiptDto, ProblemDetailsDto>, status: u16, code: &str) -> Check {
    let error = result.err().ok_or("unexpected success")?;
    assert_eq!(
        (error.status, error.code.as_str()),
        (status, code),
        "{error}"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn statement_classifier() -> Check {
    let Some(listener) = isolated().await? else {
        return Ok(());
    };
    let (_root, dir, seal, org, init) = initialize().await?;
    shutdown_graceful(&init.core, 5000).await?;
    drop(init);
    let reopen = async || {
        open_local_core(
            dir.to_owned(),
            org.to_string(),
            "in_memory_empty_test".into(),
            KeystoreUnlockCredential::master_password(PASSWORD.into(), false),
            seal.to_owned(),
        )
        .await
    };
    let tenant = format!("{}_{}", TenantId::PREFIX, &org.as_str()[4..]);
    let (sql, install) = seed(&org, false)?;
    writer(&dir, |db| {
        db.execute("INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings)
            VALUES(?1,?2,1,'Company','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}')
            ON CONFLICT(id) DO UPDATE SET tenant_account_id=excluded.tenant_account_id",[org.as_str(),&tenant])?;
        db.execute_batch(&sql)?;
        // A second admitted draft drives a deterministic change on the sole writer
        // after preview, while the first command is still awaiting the socket.
        for n in 39..=42 {
            db.execute_batch(&format!(
                "CREATE TRIGGER change_{n} AFTER INSERT ON doc_draft_entry
                WHEN NEW.deal_fingerprint='{}' BEGIN {} END;",
                tx(n + 10),
                change(&org, n)
            ))?;
        }
        Ok(())
    })?;
    let core = reopen().await?;
    dispatch_command(&core, envelope(&org, install)?).await?;
    let list: Value = (callbacks!(query, core))(TRANSACTIONS, json!({})).await?;
    assert_eq!(list.as_array().ok_or("list")?.len(), 43);
    refused(
        dispatch_command(&core, categorize(&OrgId::generate(), 13)?).await,
        403,
        "aifina.auth.org_mismatch",
    )?;
    for &(n, code) in REFUSALS {
        refused(
            dispatch_command(&core, categorize(&org, n)?).await,
            422,
            code,
        )?;
    }
    for &(n, ..) in RULES {
        dispatch_command(&core, categorize(&org, n)?).await?;
    }
    quiet(&listener).await;
    let mut ids = Vec::new();
    for &(n, name, _) in MODEL {
        let intervene = async {
            if n >= 39 {
                dispatch_command(&core, categorize(&org, n + 10)?).await?;
            }
            Ok(())
        };
        let request = categorize(&org, n)?;
        let (response, server) = tokio::join!(
            dispatch_command(&core, request),
            serve(&listener, name, intervene)
        );
        server?;
        if n == 39 {
            refused(response, 422, "aifina.treasury.earmarked_igk_violation")?;
            continue;
        }
        let receipt = response?;
        assert!(!receipt.idempotency_replayed);
        ids.push((n, receipt.aggregate_id, receipt.cmd_receipt_id));
    }
    quiet(&listener).await;
    shutdown_graceful(&core, 5000).await?;
    drop(core);
    let core = reopen().await?;
    for (n, id, receipt) in ids {
        let replay = dispatch_command(&core, categorize(&org, n)?).await?;
        assert!(replay.idempotency_replayed);
        assert_eq!(replay.aggregate_id, id);
        assert_eq!(replay.cmd_receipt_id, receipt);
    }
    quiet(&listener).await;
    shutdown_graceful(&core, 5000).await?;
    drop(core);
    writer(&dir, |db| {
        let counts: (i64, i64, i64, i64) = db.query_row(COUNTS, [org.as_str()], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })?;
        assert_eq!(counts, (35, 1, 0, 0));
        let mut stmt = db.prepare(
            "SELECT deal_fingerprint,proposed_fields FROM doc_draft_entry WHERE org_id=?1",
        )?;
        let mut rows = stmt.query([org.as_str()])?;
        let mut seen = 0;
        while let Some(row) = rows.next()? {
            let key: String = row.get(0)?;
            let raw: String = row.get(1)?;
            check(key[28..].parse()?, &serde_json::from_str(&raw)?)?;
            seen += 1;
        }
        assert_eq!(seen, 35);
        assert_eq!(
            db.execute(
                "UPDATE core_organization SET tenant_account_id=?2 WHERE id=?1",
                [org.as_str(), TenantId::generate().as_str()]
            )?,
            1
        );
        Ok(())
    })?;
    let core = reopen().await?;
    refused(
        dispatch_command(&core, categorize(&org, 13)?).await,
        403,
        "aifina.authz.access_denied",
    )?;
    shutdown_graceful(&core, 5000).await?;
    drop(core);
    quiet(&listener).await;
    writer(&dir, |db| {
        assert_eq!(
            db.query_row(
                "SELECT count(*) FROM doc_draft_entry WHERE deal_fingerprint=?1",
                [tx(13)],
                |r| r.get::<_, i64>(0)
            )?,
            0
        );
        Ok(())
    })
}
