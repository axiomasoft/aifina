//! The native importer must produce the same ordered OPEN rows with no remote ACK.
use super::*;
use aifina_client_bridge::{
    FINBRIDGE_ARCHIVE,
    api::{KeystoreUnlockCredential, import_finbridge_archive, open_local_core, shutdown_graceful},
};
use std::path::Path;
#[path = "../../../aifina-client-bridge/tests/support/encrypted_connection.rs"]
mod encrypted_connection;
#[path = "../support/finbridge_archive.rs"]
mod finbridge_archive;
#[expect(
    unused_macros,
    reason = "Only the encrypted native initializer is needed"
)]
#[path = "../../../aifina-client-bridge/tests/support/journal_host.rs"]
mod native;
const PASSWORD: &str = "StoreTesting#2026!";

#[tokio::test]
async fn native_import_reopens_original_retained_archive_before_accepting_replacement() -> TestResult
{
    let (_root, dir, seal, org, init) = native::initialize().await?;
    shutdown_graceful(&init.core, 5000).await?;
    drop(init);
    let ctx = TenantCtx {
        tenant_id: aifina_core::TenantId::parse(&format!(
            "{}_{}",
            aifina_core::TenantId::PREFIX,
            &org.as_str()[4..]
        ))?,
        org_id: org.clone(),
        actor_kind: ActorKind::Service,
        ..journal_host::ctx()
    };
    let path = Path::new(&dir);
    encrypted_connection::with_encrypted_conn(path, |db| {
        db.execute("INSERT INTO core_organization(id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,tenant_account_id,placement_epoch,write_fence_state,settings)
            VALUES (?1,1000,'Test','ZZ','USD','LEGAL_ENTITY',?2,1,'ACTIVE','{}')",[org.as_str(),ctx.tenant_id.as_str()]).map_err(|e|e.to_string())?;
        db.execute_batch(
            "CREATE TRIGGER stop_member BEFORE UPDATE OF processed_cursor ON finbridge_stream
            WHEN NEW.processed_cursor=8 BEGIN SELECT RAISE(ABORT,'interrupt member'); END",
        )
        .map_err(|e| e.to_string())
    })?;
    let key = SigningKey::from_bytes(&[13; 32]);
    let batch = [2, 8, 19].map(|cursor| member(&key, cursor, false));
    let svc = service(&ctx, &key);
    let original = finbridge_archive::archive(&svc, &batch, "\n")?;
    let changed = finbridge_archive::archive(&svc, &batch[2..], "\n")?;
    for first in [true, false] {
        let core = open_local_core(
            dir.clone(),
            org.to_string(),
            "in_memory_test".into(),
            KeystoreUnlockCredential::master_password(PASSWORD.into(), false),
            seal.clone(),
        )
        .await?;
        let import =
            async |c: &aifina_store_sqlite::adapters::finbridge::service::SignedCollection| {
                import_finbridge_archive(
                    &core,
                    "0".into(),
                    3,
                    c.body.clone(),
                    c.manifest.clone().unwrap(),
                    c.signature.clone(),
                )
                .await
            };
        let e = import(&original).await.unwrap_err();
        assert_eq!(
            (e.status, e.code.as_str()),
            (403, "aifina.authz.access_denied")
        );
        let live = service(&ctx, &key);
        let e = FINBRIDGE_ARCHIVE
            .scope(
                live.clone(),
                import(if first { &original } else { &changed }),
            )
            .await
            .unwrap_err();
        if first {
            assert_eq!(
                (e.status, e.code.as_str()),
                (500, "aifina.tax.storage_error")
            );
        } else {
            assert_eq!(
                (e.status, e.code.as_str()),
                (409, "aifina.finbridge.retained_archive")
            );
            assert_eq!(
                FINBRIDGE_ARCHIVE.scope(live, import(&original)).await?,
                "19"
            );
        }
        shutdown_graceful(&core, 5000).await?;
        drop(core);
        encrypted_connection::with_encrypted_conn(path, |db| {
            let p:(i64,i64,i64,i64,i64)=db.query_row("SELECT processed_cursor,pending_ack_cursor,confirmed_ack_cursor,effect_version,
                (SELECT count(*) FROM local_cmd_receipt WHERE command_type='finbridge.confirm_ack')
                FROM finbridge_stream WHERE org_id=?1 AND tenant_id=?2",[org.as_str(),ctx.tenant_id.as_str()],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?))).map_err(|e|e.to_string())?;
            assert_eq!(
                p,
                if first {
                    (2, 2, 0, 1, 0)
                } else {
                    (19, 19, 0, 3, 0)
                }
            );
            let mut query=db.prepare("SELECT d.cursor_seq,json_extract(d.signature_evidence_jcs,'$.index'),json_extract(d.signature_evidence_jcs,'$.collection.body')
                FROM finbridge_delivery d JOIN finbridge_quarantine q ON q.id=d.quarantine_id AND q.org_id=d.org_id AND q.tenant_id=d.tenant_id
                WHERE d.org_id=?1 AND d.tenant_id=?2 AND d.outcome='QUARANTINED' AND q.status='OPEN' AND q.quarantine_reason_code='UNKNOWN_SCHEMA_VERSION' ORDER BY 1").map_err(|e|e.to_string())?;
            let rows = query
                .query_map([org.as_str(), ctx.tenant_id.as_str()], |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, String>(2)?,
                    ))
                })
                .map_err(|e| e.to_string())?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| e.to_string())?;
            let expected: &[(i64, i64)] = if first {
                &[(2, 0)]
            } else {
                &[(2, 0), (8, 1), (19, 2)]
            };
            assert_eq!(rows.len(), expected.len());
            for ((cursor, index, body), pair) in rows.iter().zip(expected) {
                assert_eq!((*cursor, *index), *pair);
                assert_eq!(body, &original.body);
            }
            if first {
                db.execute_batch("DROP TRIGGER stop_member")
                    .map_err(|e| e.to_string())?;
            }
            Ok(())
        })?;
    }
    Ok(())
}
