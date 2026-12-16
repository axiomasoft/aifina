//! Upgrade a populated encrypted pre-confirmation journal and enforce tenant ownership.
#![forbid(unsafe_code)]
use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, OrgId, PrefixedUlid, SessionId, TenantCtx, TenantId,
};
use aifina_store_sqlite::{
    adapters::{
        agent_events::{self, EVENT, RUN, SESSION},
        apply_data_plane_migrations,
    },
    rusqlite::{Connection, named_params, params},
    standalone_db_opener::{DeviceProfile, SqliteLifecycleHost, SyncProfile},
};
use serde_json::Value;
use zeroize::Zeroizing;
type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn catalog(db: &Connection) -> Test<Vec<String>> {
    let mut stmt=db.prepare("SELECT t.name || ':' || f.[table] || ':' || f.seq || ':' || f.[from] || ':' || f.[to] || ':' || f.on_delete || ':' || f.on_update
        FROM sqlite_schema t, pragma_foreign_key_list(t.name) f
        WHERE t.type='table' AND t.name IN ('agt_session','agt_run','agt_confirmation_tokens','agt_events')
        ORDER BY 1")?;
    Ok(stmt
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?)
}

// Project the installed STRICT table back to the columns and run FK of the
// predecessor. DROP COLUMN alone cannot remove the paired decision CHECK.
fn predecessor(db: &Connection) -> Test {
    let ddl: String = db.query_row(
        "SELECT sql FROM sqlite_schema WHERE name='agt_events'",
        [],
        |r| r.get(0),
    )?;
    let old = ddl
        .lines()
        .filter(|l| !l.contains("confirmation_id") && !l.contains("hitl_decision"))
        .collect::<Vec<_>>()
        .join("\n");
    db.execute_batch(
        "DROP TABLE agt_events;
        DROP TABLE agt_confirmation_tokens;
        DROP TRIGGER agt_session_taint;
        DROP TRIGGER agt_session_delete;
        DROP TRIGGER agt_session_no_replace;
        ALTER TABLE agt_session DROP COLUMN is_tainted;
        ALTER TABLE agt_run DROP COLUMN reserved_microcredits;
        ALTER TABLE agt_run DROP COLUMN captured_microcredits;",
    )?;
    db.execute_batch(&old.replace(",\n) STRICT", "\n) STRICT"))?;
    Ok(())
}

fn seed(db: &Connection, ctx: &TenantCtx, id: &str) -> Test {
    let org = ctx.org_id.as_str();
    let actor = ctx.actor_id.as_str();
    let session = ctx.session_id.as_str();
    db.execute("INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings)
        VALUES(?1,?2,1,'Company','ZZ','USD','LEGAL_ENTITY',1,'ACTIVE','{}')",[org,ctx.tenant_id.as_str()])?;
    assert_eq!(db.execute(SESSION, params![org, session, actor, 11])?, 1);
    let run = named_params! {"$1":org,"$2":id,"$3":session,"$4":12,"$5":actor};
    assert_eq!(db.execute(RUN, run)?, 1);
    let event = params![
        org,
        id,
        "journal",
        13,
        r#"{"key":1}"#,
        r#"{"count":3}"#,
        "{}"
    ];
    assert_eq!(db.execute(EVENT, event)?, 1);
    Ok(())
}

fn history(db: &Connection, c: &TenantCtx, id: &str, tainted: bool) -> Test {
    let org = c.org_id.as_str();
    let count: i64 = db.query_row(
        include_str!("../../aifina-api/tests/approval_restart/history.sql"),
        params![org, c.actor_id.as_str(), c.session_id.as_str(), tainted, id],
        |r| r.get(0),
    )?;
    assert_eq!(count, 1);
    let page = agent_events::lookup(db, c, id)?;
    assert_eq!(page.data["event"]["result"]["count"], 3);
    let violations: i64 =
        db.query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |r| {
            r.get(0)
        })?;
    assert_eq!(violations, 0);
    Ok(())
}

fn constraint(
    result: aifina_store_sqlite::rusqlite::Result<usize>,
    code: i32,
    detail: &str,
) -> Test {
    let err = result.err().ok_or("forbidden write succeeded")?;
    assert_eq!(err.sqlite_error().map(|e| e.extended_code), Some(code));
    assert_eq!(err.to_string(), detail);
    Ok(())
}

fn guards(db: &Connection, owner: &TenantCtx, other: &TenantCtx, id: &str) -> Test {
    let org = owner.org_id.as_str();
    let session = owner.session_id.as_str();
    for sql in [
        "UPDATE agt_events SET metadata='{}' WHERE org_id=?1",
        "DELETE FROM agt_events WHERE org_id=?1",
        "INSERT OR REPLACE INTO agt_events SELECT * FROM agt_events WHERE org_id=?1",
    ] {
        constraint(db.execute(sql, [org]), 1811, "ERR_WORM_IMMUTABLE")?;
    }
    for sql in [
        "UPDATE agt_session SET is_tainted=0 WHERE org_id=?1",
        "DELETE FROM agt_session WHERE org_id=?1",
        "INSERT OR REPLACE INTO agt_session(org_id,id,actor_id,created_at_ms) SELECT org_id,id,actor_id,11 FROM agt_session WHERE org_id=?1",
    ] {
        constraint(db.execute(sql, [org]), 1811, "ERR_SESSION_IMMUTABLE")?;
    }
    let fresh = PrefixedUlid::generate("evt")?;
    constraint(db.execute("INSERT INTO agt_run(org_id,id,session_id,started_at_ms,disclosed_tools_count) VALUES(?1,?2,?3,15,0)",
        [other.org_id.as_str(),fresh.as_str(),session]),787,"FOREIGN KEY constraint failed")?;
    let token = PrefixedUlid::generate("cnf")?;
    db.execute("INSERT INTO agt_confirmation_tokens(org_id,id,run_id,plan_id,revision,initiator_actor_id,plan_sha256,token_digest,expires_at_ms)
        VALUES(?1,?2,?3,?3,1,?4,zeroblob(32),zeroblob(32),100)",[org,token.as_str(),id,owner.actor_id.as_str()])?;
    db.execute(
        RUN,
        named_params!{"$1":org,"$2":fresh.as_str(),"$3":session,"$4":14,"$5":owner.actor_id.as_str()},
    )?;
    let link="INSERT INTO agt_events(org_id,id,run_id,tool_name,confirmation_id,hitl_decision,created_at_ms,arguments,metadata)
        VALUES(?1,?2,?3,'journal',?4,'reject',15,'{}','{}')";
    constraint(
        db.execute(link, [org, fresh.as_str(), fresh.as_str(), token.as_str()]),
        787,
        "FOREIGN KEY constraint failed",
    )?;
    assert_eq!(
        db.execute(link, [org, fresh.as_str(), id, token.as_str()])?,
        1
    );
    Ok(())
}

#[tokio::test]
async fn encrypted_history_scope_and_irreversible_taint() -> Test {
    let root = tempfile::tempdir()?;
    let path = root.path().join("approval.db");
    let key = Zeroizing::new([67; 32]);
    let open =
        || SqliteLifecycleHost::open(&path, &key, SyncProfile::Normal, DeviceProfile::Desktop, 0);
    let host = open()?;
    let context = |tenant_id| TenantCtx {
        org_id: OrgId::generate(),
        tenant_id,
        actor_id: ActorId::generate(),
        session_id: SessionId::generate(),
        actor_kind: ActorKind::Human,
        active_role_id: "chief_accountant".into(),
        policy_epoch: 1,
        staff_epoch: 1,
        visible_direction_ids: "*".into(),
        read_sensitive: true,
        correlation_id: CommandReceiptId::generate(),
        operational_unit_id: None,
        scope_attrs: Default::default(),
    };
    let owner = context(TenantId::generate());
    let sibling = context(owner.tenant_id.clone());
    let foreign = context(TenantId::generate());
    let id = PrefixedUlid::generate("evt")?;
    let id = id.as_str();
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    apply_data_plane_migrations(db)?;
    let fresh = catalog(db)?;
    assert_eq!(fresh.len(), 10);
    assert!(
        fresh
            .iter()
            .any(|k| k.starts_with("agt_events:agt_confirmation_tokens:2:confirmation_id:id:"))
    );
    predecessor(db)?;
    seed(db, &owner, id)?;
    let others = [
        (&sibling, PrefixedUlid::generate("evt")?),
        (&foreign, PrefixedUlid::generate("evt")?),
    ];
    for (c, event) in &others {
        seed(db, c, event.as_str())?;
    }
    assert_eq!(
        db.query_row("SELECT count(*) FROM agt_events", [], |r| r
            .get::<_, i64>(0))?,
        3
    );
    tx.commit()?;
    for _ in 0..2 {
        let tx = host.begin_immediate_write().await?;
        let db = tx.conn()?;
        apply_data_plane_migrations(db)?;
        assert_eq!(catalog(db)?, fresh);
        history(db, &owner, id, false)?;
        for (c, event) in &others {
            history(db, c, event.as_str(), false)?;
            let scoped = TenantCtx {
                session_id: owner.session_id.clone(),
                actor_id: owner.actor_id.clone(),
                ..(*c).clone()
            };
            assert_eq!(
                agent_events::lookup(db, &scoped, id)?.data["event"],
                Value::Null
            );
            assert_eq!(
                db.execute(
                    "UPDATE agt_session SET is_tainted=1 WHERE org_id=?1 AND id=?2",
                    [c.org_id.as_str(), owner.session_id.as_str()]
                )?,
                0
            );
        }
        let wrong = TenantCtx {
            tenant_id: foreign.tenant_id.clone(),
            ..owner.clone()
        };
        let denied = agent_events::lookup(db, &wrong, id)
            .err()
            .ok_or("foreign tenant")?;
        assert_eq!(
            (denied.status, denied.code.as_str()),
            (403, "aifina.auth.permission_denied")
        );
        tx.commit()?;
    }
    let mark = "UPDATE agt_session SET is_tainted=is_tainted OR ?3 WHERE org_id=?1 AND id=?2";
    for commit in [false, true] {
        let tx = host.begin_immediate_write().await?;
        let db = tx.conn()?;
        history(db, &owner, id, false)?;
        assert_eq!(
            db.execute(
                mark,
                params![owner.org_id.as_str(), owner.session_id.as_str(), true]
            )?,
            1
        );
        history(db, &owner, id, true)?;
        if commit {
            tx.commit()?
        }
    }
    let tx = host.begin_immediate_write().await?;
    guards(tx.conn()?, &owner, &sibling, id)?;
    tx.commit()?;
    drop(host);
    assert_ne!(&std::fs::read(&path)?[..16], b"SQLite format 3\0");
    let reopened = open()?;
    let tx = reopened.begin_immediate_write().await?;
    let db = tx.conn()?;
    assert_eq!(
        db.execute(
            mark,
            params![owner.org_id.as_str(), owner.session_id.as_str(), false]
        )?,
        1
    );
    history(db, &owner, id, true)?;
    assert_eq!(catalog(db)?, fresh);
    tx.commit()?;
    Ok(())
}
