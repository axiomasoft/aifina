//! Exercise the installed policies without application-level predicates.
use super::{
    PgPool, TenantPrologueCtx, TenantTx, TenantTxPrologue, isolation_database,
    support::metadata_database, vat_advance::assert_sqlstate,
};
use aifina_core::{ActorId, OrgId, TaxId, TenantId};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

struct Scope {
    ctx: TenantPrologueCtx,
    unit: TaxId,
    row: TaxId,
}

impl Scope {
    async fn write<'a>(&self, pool: &'a PgPool) -> TestResult<TenantTx<'a>> {
        Ok(TenantTx::begin(pool, TenantTxPrologue::write(self.ctx.clone())).await?)
    }

    async fn seed(admin: &PgPool, tenant: &TenantId) -> TestResult<Self> {
        let org = OrgId::generate();
        metadata_database::seed_pg_org_and_accounts(
            admin,
            tenant.as_str(),
            org.as_str(),
            1,
            "ACTIVE",
            false,
        )
        .await?;
        let scope = Self {
            ctx: TenantPrologueCtx {
                tenant_id: tenant.to_string(),
                org_id: org.to_string(),
                actor_id: ActorId::generate().to_string(),
                active_persona: "builtin.owner".into(),
                visible_direction_ids: "*".into(),
                read_sensitive: true,
                sandbox: false,
                placement_epoch: 1,
            },
            unit: TaxId::generate(),
            row: TaxId::generate(),
        };
        let mut tx = scope.write(admin).await?;
        let inserted = sqlx::query("WITH pack AS (
          INSERT INTO tax_pack_install(id,tenant_id,org_id,pack_code,jurisdiction_id,semver,content_sha256,signature_ed25519,status,installed_at_ms,package_id,manifest_jcs,pack_data_jcs,pack_bytes,trust_state_jcs)
          VALUES($1,$2,$3,'pack.ru.vat.2026','tax_01J0000000000000000000041J','2026.1.0',repeat('1',64),'00','STAGED',1000,'pkg_01J0000000000000000000041P','{}','{}',decode('00','hex'),'{}')
          RETURNING id,org_id,jurisdiction_id), regime AS (
          INSERT INTO tax_regime(id,org_id,created_at,code,name_i18n,payer_kinds,compatible_with,pack_install_id,jurisdiction_id,name,tax_family,accounting_basis,deduction_mode,filing_cadence,valid_from,recorded_at_ms,config_json)
          SELECT $4,org_id,1000,'ru_osno','{}','[]','[]',id,jurisdiction_id,'OSNO','CORPORATE_INCOME','ACCRUAL','NONE','QUARTERLY','2025-01-01',1000,'{}' FROM pack
          RETURNING id,org_id,jurisdiction_id)
          INSERT INTO tax_filing_unit(id,tenant_id,org_id,jurisdiction_id,regime_id,reporting_currency,reporting_exponent,coa_profile_ref,effective_from,recorded_at_ms)
          SELECT $5,$2,org_id,jurisdiction_id,id,'RUB',2,'rsbu_94n','2025-01-01',1000 FROM regime")
          .bind(TaxId::generate().as_str()).bind(tenant.as_str()).bind(org.as_str()).bind(TaxId::generate().as_str()).bind(scope.unit.as_str())
          .execute(tx.conn()).await?;
        assert_eq!(inserted.rows_affected(), 1);
        tx.commit().await?;
        Ok(scope)
    }
}

struct Table {
    name: &'static str,
    insert: &'static str,
    ids: &'static str,
    update: &'static str,
    delete: &'static str,
    rehome: &'static str,
    snapshot: &'static str,
}

// Only literal identifiers enter SQL. All scope and row data are bound separately.
macro_rules! table {
    ($name:literal,$columns:literal,$values:literal) => {
        Table {
            name: $name,
            insert: concat!(
                "INSERT INTO ",
                $name,
                " (id,org_id,filing_unit_id,updated_at_ms,",
                $columns,
                ") VALUES ($1,$2,$3,1000,",
                $values,
                ")"
            ),
            ids: concat!("SELECT id FROM ", $name),
            update: concat!("UPDATE ", $name, " SET updated_at_ms=2000 WHERE id=$1"),
            delete: concat!("DELETE FROM ", $name, " WHERE id=$1"),
            rehome: concat!(
                "UPDATE ",
                $name,
                " SET org_id=$2,filing_unit_id=$3 WHERE id=$1"
            ),
            snapshot: concat!(
                "SELECT to_jsonb(t)::text FROM ",
                $name,
                " t ORDER BY org_id,id"
            ),
        }
    };
}

const TABLES: [Table; 3] = [
    table!(
        "ru_tax_loss_pool",
        "origin_tax_year,original_loss_minor,remaining_loss_minor,created_at_ms",
        "CASE WHEN $4 THEN 2024 ELSE 2025 END,10000,10000,1000"
    ),
    table!(
        "ru_ausn_monthly_settlement",
        "period_month,ausn_object,bank_markup_deadline_on,local_projected_tax_minor,payment_due_on",
        "CASE WHEN $4 THEN '2026-04' ELSE '2026-03' END,'INCOME_MINUS_EXP_20',CASE WHEN $4 THEN '2026-05-07' ELSE '2026-04-07' END,3000000,CASE WHEN $4 THEN '2026-05-25' ELSE '2026-04-25' END"
    ),
    table!(
        "ru_patent_registry",
        "patent_number,oktmo,activity_code,valid_from,valid_to,potential_annual_income_minor,calculated_patent_tax_minor,pay_1_due_on,pay_1_minor",
        "CASE WHEN $4 THEN 'PAT-2' ELSE 'PAT-1' END,'45000000','47.11','2026-01-01','2026-03-31',10000000,150000,'2026-03-31',150000"
    ),
];

async fn catalog(tx: &mut TenantTx<'_>, name: &str) -> TestResult {
    let active: bool = sqlx::query_scalar("SELECT current_setting('server_version_num')::int / 10000=19
        AND current_user='aifina_runtime' AND pg_has_role(current_user,'axioma_app','USAGE')
        AND NOT rolsuper AND NOT rolbypassrls AND row_security_active(c.oid)
        AND c.relrowsecurity AND c.relforcerowsecurity AND pg_get_userbyid(c.relowner)='aifina_owner'
        FROM pg_class c JOIN pg_roles ON rolname=current_user WHERE c.oid=$1::text::regclass")
        .bind(name).fetch_one(tx.conn()).await?;
    assert!(active, "{name}");
    let policies: Vec<String> = sqlx::query_scalar("SELECT concat_ws('/', policyname,roles::text,permissive,cmd,
        CASE WHEN qual IS NULL THEN '-' WHEN qual='false' THEN 'deny'
          WHEN qual LIKE '%current_org_id()%' THEN 'org' WHEN qual LIKE '%current_actor_id()%' THEN 'actor' ELSE '?' END,
        CASE WHEN with_check IS NULL THEN '-' WHEN with_check LIKE '%current_org_id()%' THEN 'org'
          WHEN with_check LIKE '%current_actor_id()%' THEN 'actor' ELSE '?' END)
        FROM pg_policies WHERE schemaname='public' AND tablename=$1 ORDER BY policyname")
        .bind(name).fetch_all(tx.conn()).await?;
    assert_eq!(
        policies,
        [
            "axg_guard_scope/{axioma_ledger_guard}/PERMISSIVE/ALL/org/org",
            "axg_guard_tenant/{axioma_ledger_guard}/RESTRICTIVE/ALL/org/org",
            "axg_scope_delete/{axioma_app}/PERMISSIVE/DELETE/deny/-",
            "axg_scope_insert/{axioma_app}/PERMISSIVE/INSERT/-/actor",
            "axg_scope_select/{axioma_app}/PERMISSIVE/SELECT/actor/-",
            "axg_scope_update/{axioma_app}/PERMISSIVE/UPDATE/actor/org",
            "axg_tenant/{axioma_app}/RESTRICTIVE/ALL/org/org",
        ],
        "{name}"
    );
    Ok(())
}

async fn probe(app: &PgPool, t: &Table, caller: &Scope, all: &[Scope]) -> TestResult {
    let mut tx = caller.write(app).await?;
    catalog(&mut tx, t.name).await?;
    let ids: Vec<String> = sqlx::query_scalar(t.ids).fetch_all(tx.conn()).await?;
    assert_eq!(ids, [caller.row.as_str()]);
    for victim in all {
        let id = victim.row.as_str();
        let updated = sqlx::query(t.update).bind(id).execute(tx.conn()).await?;
        assert_eq!(updated.rows_affected(), u64::from(victim.row == caller.row));
        assert_eq!(
            sqlx::query(t.delete)
                .bind(id)
                .execute(tx.conn())
                .await?
                .rows_affected(),
            0
        );
    }
    tx.rollback().await?;

    let fresh = TaxId::generate();
    let insert = |scope: &Scope| {
        sqlx::query(t.insert)
            .bind(fresh.to_string())
            .bind(scope.ctx.org_id.to_owned())
            .bind(scope.unit.to_string())
            .bind(true)
    };
    for victim in all.iter().filter(|v| v.row != caller.row) {
        let mut tx = caller.write(app).await?;
        assert_sqlstate(insert(victim).execute(tx.conn()).await, "42501")?;
        tx.rollback().await?;

        let mut tx = caller.write(app).await?;
        assert_eq!(insert(caller).execute(tx.conn()).await?.rows_affected(), 1);
        let rehome = sqlx::query(t.rehome)
            .bind(fresh.as_str())
            .bind(&victim.ctx.org_id)
            .bind(victim.unit.as_str());
        assert_sqlstate(rehome.execute(tx.conn()).await, "42501")?;
        tx.rollback().await?;

        let mut tx = caller.write(app).await?;
        let bad_parent = sqlx::query(t.rehome)
            .bind(caller.row.as_str())
            .bind(&caller.ctx.org_id)
            .bind(victim.unit.as_str());
        assert_sqlstate(bad_parent.execute(tx.conn()).await, "23503")?;
        tx.rollback().await?;
    }
    Ok(())
}

#[tokio::test]
async fn paired_policies_isolate_siblings_and_unrelated_organizations() -> TestResult {
    let pg = isolation_database("regimes_scope").await?;
    let admin = pg.superuser(pg.src_db).await?;
    metadata_database::apply_dp_ddl(&admin).await?;
    sqlx::raw_sql("INSERT INTO tax_jurisdiction(id,iso_code,level,name,currency_code,valid_from)
        VALUES('tax_01J0000000000000000000041J','RU','COUNTRY','RU','RUB','2020-01-01');
        INSERT INTO regc_package(id,created_at,version,channel,scope,content_schema_version,signature_meta,manifest_hash,pack_kind)
        VALUES('pkg_01J0000000000000000000041P',1000,'2026.1.0','stable','global',2,'{}',repeat('1',64),'federal_base')").execute(&admin).await?;
    let t1 = TenantId::generate();
    let scopes = [
        Scope::seed(&admin, &t1).await?,
        Scope::seed(&admin, &t1).await?,
        Scope::seed(&admin, &TenantId::generate()).await?,
    ];
    let app = PgPool::connect(&pg.dsn(pg.src_db, "aifina_runtime", "aifina_rt_pw")).await?;
    for t in TABLES {
        for s in &scopes {
            let mut tx = s.write(&app).await?;
            let result = sqlx::query(t.insert)
                .bind(s.row.as_str())
                .bind(&s.ctx.org_id)
                .bind(s.unit.as_str())
                .bind(false)
                .execute(tx.conn())
                .await?;
            assert_eq!(result.rows_affected(), 1);
            tx.commit().await?;
        }
        let snapshot = || sqlx::query_scalar::<_, String>(t.snapshot).fetch_all(&admin);
        let before = snapshot().await?;
        assert_eq!(before.len(), 3);
        for s in &scopes {
            probe(&app, &t, s, &scopes).await?;
        }
        assert_eq!(snapshot().await?, before);
    }
    Ok(())
}
