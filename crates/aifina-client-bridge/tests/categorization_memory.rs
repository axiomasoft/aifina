//! Encrypted memory upgrade, isolation, restart and confirmed edit.
#![forbid(unsafe_code)]
#[path = "../../aifina-api/tests/support/categorization.rs"]
mod fixture;
#[expect(
    unused_macros,
    dead_code,
    reason = "Use direct CQRS ports to inspect errors under multiple tenants"
)]
#[path = "support/journal_host.rs"]
mod journal_host;
use aifina_client_bridge::api::*;
use aifina_core::{OrgId, TenantCtx};
use aifina_store_sqlite::{
    adapters::apply_data_plane_migrations,
    rusqlite::{Connection, ffi, params},
};
use fixture::*;
use serde_json::json;

const GRANT: &str = "INSERT INTO agt_autonomy_grants(id,tenant_id,org_id,issuer_identity_id,cap_minor,currency,created_at)
        VALUES('grt_01J00000000000000000000020',$1,$2,$3,100,'USD',1)";

const INSERT: &str = "INSERT INTO org_categorization_embedding(org_id,id,model_revision,embedding) VALUES(?1,?2,?3,?4)";
fn catalog(db: &Connection) -> Check<Vec<String>> {
    assert!(db.query_row("PRAGMA foreign_keys", [], |row| row.get::<_, bool>(0))?);
    assert!(!db.prepare("PRAGMA foreign_key_check")?.exists([])?);
    let keys = db
        .prepare("PRAGMA foreign_key_list(org_categorization_embedding)")?
        .query_map([], |r| {
            Ok(format!(
                "{}:{}:{}:{}:{}:{}:{}",
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, String>(6)?
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    assert_eq!(
        keys,
        [
            "0:0:org_categorization_memory:org_id:org_id:NO ACTION:NO ACTION",
            "0:1:org_categorization_memory:id:id:NO ACTION:NO ACTION"
        ]
    );
    Ok(keys)
}

fn seed(db: &Connection, c: &TenantCtx, foreign: &[TenantCtx]) -> Check {
    let fresh = catalog(db)?;
    db.execute_batch("DROP TABLE org_categorization_embedding")?;
    for ctx in [c, &foreign[0], &foreign[1]] {
        db.execute("INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings)
            VALUES(?1,?2,1,'Company','ZZ','USD','LEGAL_ENTITY',1,'ACTIVE','{}')",[ctx.org_id.as_str(),ctx.tenant_id.as_str()])?;
    }
    db.execute_batch(&history(true))?;
    let streak = || db.query_row(STREAK, [ORG, FIRST], |r| r.get::<_, i64>(0));
    assert_eq!(streak()?, 20);
    apply_data_plane_migrations(db)?;
    assert_eq!(catalog(db)?, fresh);
    assert_eq!(streak()?, 20);
    for (id, text) in SAMPLES.into_iter().rev() {
        let bytes: Vec<_> = vector(text)?
            .into_iter()
            .flat_map(i16::to_le_bytes)
            .collect();
        db.execute(INSERT, params![ORG, memory_id(id), MODEL, bytes])?;
    }
    // A full first page of weaker examples for the same category must
    // neither displace the winner on page two nor earn extra RRF votes.
    assert_eq!(db.execute(
        "WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<128)
         INSERT INTO org_categorization_memory(org_id,id,account_id,party_id,purpose_key,category,confirmed_count)
         SELECT org_id,printf('mem_01H%023d',i),account_id,party_id,purpose_key||i,category,1
         FROM org_categorization_memory,n WHERE org_id=?1 AND id=?2",
        [ORG,&memory_id("70")],
    )?,128);
    assert_eq!(
        db.execute(
            "INSERT INTO org_categorization_embedding(org_id,id,model_revision,embedding)
         SELECT m.org_id,m.id,e.model_revision,e.embedding
         FROM org_categorization_memory m JOIN org_categorization_embedding e ON m.org_id=e.org_id
         WHERE m.org_id=?1 AND e.id=?2 AND m.id LIKE 'mem_01H%'",
            [ORG, &memory_id("70")],
        )?,
        128
    );
    let bytes = vec![1_u8; 1024];
    for ctx in foreign {
        let e = db
            .execute(INSERT, params![ctx.org_id.as_str(), FIRST, MODEL, bytes])
            .err()
            .ok_or("unexpected success for foreign parent")?;
        assert_eq!(
            e.sqlite_error().map(|x| x.extended_code),
            Some(ffi::SQLITE_CONSTRAINT_FOREIGNKEY)
        );
    }
    for (model, blob) in [
        (MODEL, &bytes[..1023]),
        (MODEL, &[0_u8; 1024][..]),
        ("unknown", &bytes[..]),
    ] {
        let e = db
            .execute(INSERT, params![ORG, memory_id("44"), model, blob])
            .err()
            .ok_or("unexpected success for invalid embedding")?;
        assert_eq!(
            e.sqlite_error().map(|x| x.extended_code),
            Some(ffi::SQLITE_CONSTRAINT_CHECK)
        );
    }
    apply_data_plane_migrations(db)?;
    assert_eq!(catalog(db)?, fresh);
    assert_eq!(streak()?, 20);
    db.execute_batch(&accounts())?;
    db.execute(GRANT, [c.tenant_id.as_str(), ORG, c.actor_id.as_str()])?;
    Ok(())
}

#[tokio::test]
async fn native_confirmed_history() -> Check {
    let (_root, dir, seal, org, init) = journal_host::initialize_for(OrgId::parse(ORG)?).await?;
    let mut core = init.core;
    let c = core.settlement_ports().3?;
    let foreign = peers(&c);
    {
        let tx = core.settlement_ports().0.begin_immediate_write().await?;
        seed(tx.conn()?, &c, &foreign)?;
        tx.commit()?;
    }
    for pass in 0..3 {
        if pass > 0 {
            shutdown_graceful(&core, 5000).await?;
            drop(core);
            core = open_local_core(
                dir.to_owned(),
                org.to_string(),
                "in_memory_test".into(),
                KeystoreUnlockCredential::master_password("StoreTesting#2026!".into(), false),
                seal.to_owned(),
            )
            .await?;
        }
        let (host, bus, reads, _) = core.settlement_ports();
        let tx = host.begin_immediate_write().await?;
        let db = tx.conn()?;
        catalog(db)?;
        let shape: (i64, i64, i64, String) = db.query_row(
            "SELECT count(*),min(length(embedding)),max(length(embedding)),
            max(CASE WHEN id=?2 THEN hex(substr(embedding,1,6)) END)
            FROM org_categorization_embedding WHERE org_id=?1 AND typeof(embedding)='blob'",
            [ORG, FIRST],
            |r| r.try_into(),
        )?;
        assert_eq!(shape, (135, 1024, 1024, "FCFFCFFFF1FF".into()));
        let streak: i64 = db.query_row(STREAK, [ORG, FIRST], |r| r.get(0))?;
        assert_eq!(streak, if pass == 2 { 0 } else { 20 });
        tx.commit()?;
        verify(&reads, &c, &foreign, pass == 2).await?;
        if pass == 0 {
            invalid_requests(&reads, &c).await?;
            let wrong = TenantCtx {
                tenant_id: foreign[1].tenant_id.to_owned(),
                ..c.to_owned()
            };
            for v in [json!({}), filters(true)?] {
                denied(&reads, &wrong, v, 403, "aifina.authz.access_denied").await?;
            }
        }
        if pass == 1 {
            draft(bus, &c).await?;
            let tx = host.begin_immediate_write().await?;
            assert_eq!(tx.conn()?.execute(LINK, [PARTY, ORG, DOC])?, 1);
            tx.commit()?;
            edit(bus, &c).await?;
            verify(&reads, &c, &foreign, true).await?;
        }
    }
    shutdown_graceful(&core, 5000).await?;
    Ok(())
}
