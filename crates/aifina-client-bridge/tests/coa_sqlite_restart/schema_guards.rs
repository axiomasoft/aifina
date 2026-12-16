//! Book-scoped accounts, journal hot-slot foreign keys and WORM dimensions on the current schema.

use std::{collections::BTreeMap, error::Error};

use aifina_core::{
    AccountId, ActorId, ActorKind, BusinessDate, CommandReceiptId, OrgId, PrefixedUlid, SessionId,
    TenantCtx, TenantId, domain::temporal::TemporalSlice,
};
use aifina_ledger::domain::coa::{BookScope, ReportingRole};
use aifina_ledger::domain::dimensions::{ExtraDimTypeCode, canonicalize_extra_dimensions};
use aifina_ledger::ports::{coa::CoaRepository, dimensions::DimensionSetRepository};
use aifina_store_sqlite::adapters::coa::{SqliteCoaRepository, apply_coa_dimensions_migration};
use aifina_store_sqlite::rusqlite::{Connection, TransactionBehavior, params};
use serde_json::json;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

pub(super) async fn exercise() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("accounts.sqlite");
    let mut conn = Connection::open(&path)?;
    conn.pragma_update(None, "foreign_keys", true)?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute_batch(include_str!(
        "../../../../migrations/sqlite/0003_sdk_baseline_tables_strict.sql"
    ))?;
    apply_coa_dimensions_migration(&tx)?;
    tx.commit()?;

    let org = OrgId::generate();
    let account = AccountId::generate();
    let version = PrefixedUlid::generate("acv")?;
    let insert_account =
        "INSERT INTO fin_account(id,org_id,created_at,book_scope,code,kind,currency,opened_on)
        VALUES(?1,?2,1000,?3,?4,?5,'USD','2025-01-01')";
    conn.execute(
        insert_account,
        params![account.as_str(), org.as_str(), "MGMT", "M.CASH", "active"],
    )?;
    let duplicate = AccountId::generate();
    let error = conn
        .execute(
            insert_account,
            params![duplicate.as_str(), org.as_str(), "MGMT", "M.CASH", "active"],
        )
        .err()
        .ok_or("database unexpectedly accepted invalid data")?;
    assert!(
        error.to_string().contains("UNIQUE constraint failed"),
        "{error}"
    );
    conn.execute(
        insert_account,
        params![duplicate.as_str(), org.as_str(), "RSBU", "M.CASH", "active"],
    )?;

    let insert_version = "INSERT INTO fin_account_version
        (id,org_id,created_at,account_id,code,account_class,account_kind,is_postable,name_i18n,parent_path,valid_from,recorded_at,is_pre_tax_profit)
        VALUES(?1,?2,?3,?4,?5,?6,?7,1,'{}','/',?8,?3,1)";
    conn.execute(
        insert_version,
        params![
            version.as_str(),
            org.as_str(),
            1000,
            account.as_str(),
            "M.CASH",
            "balance",
            "active",
            "2025-01-01"
        ],
    )?;
    let probe_id = PrefixedUlid::generate("acv")?;
    let bridge = AccountId::generate();
    conn.execute(
        insert_account,
        params![
            bridge.as_str(),
            org.as_str(),
            "RSBU",
            "000.FAKE",
            "off_balance_bridge"
        ],
    )?;
    let error = conn
        .execute(
            insert_version,
            params![
                probe_id.as_str(),
                org.as_str(),
                2000,
                bridge.as_str(),
                "000.FAKE",
                "off_balance",
                "off_balance_bridge",
                "2025-01-01"
            ],
        )
        .err()
        .ok_or("database unexpectedly accepted invalid data")?;
    assert!(
        error.to_string().contains("ERR_INVALID_OFF_BALANCE_BRIDGE"),
        "{error}"
    );
    let error = conn
        .execute(
            insert_version,
            params![
                probe_id.as_str(),
                org.as_str(),
                2000,
                account.as_str(),
                "M.CASH",
                "balance",
                "active",
                "2025-06-01"
            ],
        )
        .err()
        .ok_or("database unexpectedly accepted invalid data")?;
    assert!(
        error.to_string().contains("ERR_TEMPORAL_OVERLAP"),
        "{error}"
    );
    let error = conn
        .execute(
            insert_version,
            params![
                probe_id.as_str(),
                org.as_str(),
                2000,
                account.as_str(),
                "M.WRONG",
                "balance",
                "active",
                "2025-06-01"
            ],
        )
        .err()
        .ok_or("database unexpectedly accepted invalid data")?;
    assert!(
        error.to_string().contains("ERR_ACCOUNT_IDENTITY_MISMATCH"),
        "{error}"
    );

    let next = PrefixedUlid::generate("acv")?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let error = tx.execute("UPDATE fin_account_version SET superseded_by_id=?1,superseded_at=3000,is_pre_tax_profit=0 WHERE org_id=?2 AND id=?3",
        params![next.as_str(),org.as_str(),version.as_str()]).err().ok_or("supersede changed historical pre-tax profit reporting")?;
    assert!(
        error.to_string().contains("ERR_TEMPORAL_UPDATE_FORBIDDEN"),
        "{error}"
    );
    tx.execute("UPDATE fin_account_version SET superseded_by_id=?1,superseded_at=3000 WHERE org_id=?2 AND id=?3",
        params![next.as_str(),org.as_str(),version.as_str()])?;
    tx.execute(
        insert_version,
        params![
            next.as_str(),
            org.as_str(),
            3000,
            account.as_str(),
            "M.CASH",
            "balance",
            "active",
            "2025-01-01"
        ],
    )?;
    tx.commit()?;
    let error = conn
        .execute(
            "UPDATE fin_account_version SET superseded_at=4000 WHERE org_id=?1 AND id=?2",
            params![org.as_str(), version.as_str()],
        )
        .err()
        .ok_or("database unexpectedly accepted invalid data")?;
    assert!(
        error.to_string().contains("ERR_TEMPORAL_UPDATE_FORBIDDEN"),
        "{error}"
    );
    journal_party_guards(&mut conn, &org, &version)?;

    let planted_id = PrefixedUlid::generate("dim")?;
    let item = PrefixedUlid::generate("itm")?;
    let other_item = PrefixedUlid::generate("itm")?;
    let canonical =
        canonicalize_extra_dimensions(&BTreeMap::from([(ExtraDimTypeCode::Item, item)]))?
            .ok_or("missing dimensions")?;
    let insert_set = "INSERT INTO fin_dimension_set(id,org_id,created_at,canonical_blake3_hex,dims_jcs,dim_count) VALUES(?1,?2,1000,?3,?4,?5)";
    let other_dims = json!({"ITEM":other_item}).to_string();
    let error = conn
        .execute(
            insert_set,
            params![
                planted_id.as_str(),
                org.as_str(),
                &canonical.canonical_blake3_hex,
                &other_dims,
                17
            ],
        )
        .err()
        .ok_or("database unexpectedly accepted invalid data")?;
    assert!(error.to_string().contains("CHECK constraint"), "{error}");
    conn.execute(
        insert_set,
        params![
            planted_id.as_str(),
            org.as_str(),
            &canonical.canonical_blake3_hex,
            &other_dims,
            1
        ],
    )?;
    conn.execute("INSERT INTO fin_dimension_set_entry(org_id,dimension_set_id,dim_type_code,target_ulid) VALUES(?1,?2,'ITEM',?3)", params![org.as_str(),planted_id.as_str(),other_item.as_str()])?;
    let error = conn
        .execute(
            "UPDATE fin_dimension_set SET dims_jcs='{}' WHERE org_id=?1 AND id=?2",
            params![org.as_str(), planted_id.as_str()],
        )
        .err()
        .ok_or("database unexpectedly accepted invalid data")?;
    assert!(error.to_string().contains("ERR_WORM_IMMUTABLE"), "{error}");
    drop(conn);

    let conn = Connection::open(&path)?;
    conn.pragma_update(None, "foreign_keys", true)?;
    let ctx = TenantCtx {
        org_id: org,
        actor_id: ActorId::generate(),
        actor_kind: ActorKind::Human,
        tenant_id: TenantId::generate(),
        session_id: SessionId::generate(),
        active_role_id: "owner".into(),
        policy_epoch: 1,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::generate(),
        visible_direction_ids: "*".into(),
        read_sensitive: true,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    };
    let mut repo = SqliteCoaRepository::new(&conn);
    for (known_at_ms, expected) in [(2500, &version), (3500, &next)] {
        let cash = repo
            .resolve_account_by_code(
                &ctx,
                BookScope::Mgmt,
                "M.CASH",
                TemporalSlice {
                    valid_on: BusinessDate::parse("2025-06-01")?,
                    known_at_ms,
                },
            )
            .await?
            .ok_or("missing historical account version")?;
        assert_eq!((&cash.account_id, &cash.id), (&account, expected));
        assert_eq!(cash.reporting_role, ReportingRole::PreTaxProfit);
    }
    let error = repo
        .intern_canonical_set(&ctx, &canonical, &PrefixedUlid::generate("dim")?, 4000)
        .await
        .err()
        .ok_or("database unexpectedly accepted invalid data")?;
    assert_eq!(error.code, "aifina.ledger.dimension_digest_collision");
    Ok(())
}

fn journal_party_guards(conn: &mut Connection, org: &OrgId, version: &PrefixedUlid) -> Result<()> {
    for (target, column) in [
        ("party_party", "party_id"),
        ("cat_contract", "contract_id"),
        ("ref_direction", "direction_id"),
        ("ref_article", "article_id"),
        ("fin_dimension_set", "dimension_set_id"),
    ] {
        let count: i64 = conn.query_row(
            r#"SELECT COUNT(*) FROM (SELECT id FROM pragma_foreign_key_list('fin_journal_line')
                WHERE "table"=?1 AND on_delete='RESTRICT' GROUP BY id HAVING COUNT(*)=2
                    AND SUM("from"='org_id' AND "to"='org_id')=1 AND SUM("from"=?2 AND "to"='id')=1)"#,
            params![target,column], |row| row.get(0))?;
        assert_eq!(count, 1, "missing (org_id, {column}) reference to {target}");
    }
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let owned = PrefixedUlid::generate("pty")?;
    let foreign = PrefixedUlid::generate("pty")?;
    for (tenant, party) in [(org, &owned), (&OrgId::generate(), &foreign)] {
        tx.execute("INSERT INTO party_party(org_id,id,created_at,kind,name,name_sort_key,ext,is_active,is_folder,hierarchy_path)
            VALUES(?1,?2,1000,'org','Company','company','{}',1,0,'/')",params![tenant.as_str(),party.as_str()])?;
    }
    let group = PrefixedUlid::generate("grp")?;
    let entry = PrefixedUlid::generate("jrn")?;
    let raw = json!({"id":group,"identities":[{"id":entry}],"posting":{
        "economicDate":"2025-06-01","docSignedOn":"2025-06-01","occurredOn":"2025-06-01","functionalCurrency":"USD",
        "reconBridgeCode":"SCOPE_MGMT_ONLY","entries":[{"bookCode":"MGMT","lines":[]}]
    }}).to_string();
    tx.execute(
        include_str!("../../../aifina-store-sqlite/sql/universal_journal/queries/insert_group.sql"),
        params![org.as_str(), "*", raw, 2500, 1, true],
    )?;
    tx.execute(
        include_str!(
            "../../../aifina-store-sqlite/sql/universal_journal/queries/insert_entries.sql"
        ),
        params![
            org.as_str(),
            group.as_str(),
            "operator",
            "request",
            "guard-test",
            "Party guard",
            r#"["MGMT"]"#
        ],
    )?;
    let insert_line = "INSERT INTO fin_journal_line(id,org_id,created_at,entry_id,book_code,line_no,side,account_version_id,amount_minor,currency,base_amount_minor,qty_micro,party_id,is_red_storno,is_sensitive_entry,recon_bridge_code)
        VALUES (?1,?2,2500,?3,'MGMT',?4,'debit',?5,1,'USD',1,0,?6,0,0,'SCOPE_MGMT_ONLY')";
    let line = PrefixedUlid::generate("jln")?;
    let error = tx
        .execute(
            insert_line,
            params![
                line.as_str(),
                org.as_str(),
                entry.as_str(),
                1,
                version.as_str(),
                foreign.as_str()
            ],
        )
        .err()
        .ok_or("database unexpectedly accepted invalid data")?;
    assert!(
        error.to_string().contains("ERR_FOREIGN_PARTY_TARGET"),
        "{error}"
    );
    tx.execute(
        insert_line,
        params![
            line.as_str(),
            org.as_str(),
            entry.as_str(),
            1,
            version.as_str(),
            owned.as_str()
        ],
    )?;
    let error = tx
        .execute(
            "DELETE FROM party_party WHERE org_id=?1 AND id=?2",
            params![org.as_str(), owned.as_str()],
        )
        .err()
        .ok_or("database unexpectedly accepted invalid data")?;
    assert!(
        error.to_string().contains("FOREIGN KEY constraint"),
        "{error}"
    );
    let error = tx
        .execute(
            "DELETE FROM fin_journal_line WHERE org_id=?1 AND id=?2",
            params![org.as_str(), line.as_str()],
        )
        .err()
        .ok_or("database unexpectedly accepted invalid data")?;
    assert!(error.to_string().contains("ERR_WORM_IMMUTABLE"), "{error}");
    tx.rollback()?;
    Ok(())
}
