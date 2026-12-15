//! Cluster administration and CP operations. Tenant data is handled by the licensing store.
use crate::{
    PgEntitlementStore, PgLicensingConfig, PlacementRouter, TenantPrologueCtx, TenantTx,
    TenantTxPrologue, licensing::state_apply::apply_verified_envelope_to_pod_pool,
};
use aifina_licensing::TrustedKeyRing;
use sqlx::{AssertSqlSafe, PgPool};
use std::time::{SystemTime, UNIX_EPOCH};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// Control-plane operations bound to one dedicated instance.
pub struct DedicatedPlacement<'a> {
    cp: &'a PgPool,
    schema: &'a str,
    tenant: &'a str,
    org: &'a str,
    instance: &'a str,
}

impl<'a> DedicatedPlacement<'a> {
    /// Validate the schema identifier before interpolating it into SQL.
    pub fn new(
        cp: &'a PgPool,
        schema: &'a str,
        tenant: &'a str,
        org: &'a str,
        instance: &'a str,
    ) -> Result<Self> {
        super::pod_maintenance::validate_pg_ident(schema)?;
        Ok(Self {
            cp,
            schema,
            tenant,
            org,
            instance,
        })
    }

    /// Accept an existing database only for a replay and the same database owner.
    pub async fn create_database(&self, template: &str, replay: bool) -> Result<()> {
        let db = self.instance.to_ascii_lowercase();
        let ddl: String =
            sqlx::query_scalar("SELECT format('CREATE DATABASE %I TEMPLATE %I',$1::text,$2::text)")
                .bind(&db)
                .bind(template)
                .fetch_one(self.cp)
                .await?;
        match sqlx::raw_sql(AssertSqlSafe(ddl)).execute(self.cp).await {
            Ok(_) => Ok(()),
            Err(sqlx::Error::Database(e)) if replay && e.code().as_deref() == Some("42P04") => {
                sqlx::query("SELECT 1 FROM pg_database WHERE datname=$1 AND datdba=current_user::regrole AND datallowconn")
                    .bind(db).fetch_one(self.cp).await?;
                Ok(())
            }
            Err(e) => Err(e.into()),
        }
    }

    /// Commit placement and seed authority on the new pod.
    pub async fn commit(&self, migration_dsn: &str) -> Result<()> {
        let q = format!(
            "SELECT {}.commit_dedicated_placement($1,$2,$3,$4)",
            self.schema
        );
        sqlx::query(AssertSqlSafe(q))
            .bind(self.tenant)
            .bind(self.org)
            .bind(self.instance)
            .bind(self.instance.to_ascii_lowercase())
            .execute(self.cp)
            .await?;
        let sql = format!("SELECT origin_lineage_id FROM {}.cp_runtime_authority_ledger
              WHERE org_id=$1 AND pod_id=$2 AND expected_writer_epoch=1 AND NOT fenced_pitr_quarantine", self.schema);
        let lineage: String = sqlx::query_scalar(AssertSqlSafe(sql))
            .bind(self.org)
            .bind(self.instance)
            .fetch_one(self.cp)
            .await?;
        let pool = PgPool::connect(migration_dsn).await?;
        let scope = TenantPrologueCtx {
            tenant_id: self.tenant.to_owned(),
            org_id: self.org.to_owned(),
            actor_id: "sys:host-deployer".into(),
            active_persona: "instance_admin".into(),
            visible_direction_ids: String::new(),
            read_sensitive: false,
            sandbox: false,
            placement_epoch: 1,
        };
        let mut tx = TenantTx::begin(&pool, TenantTxPrologue::write(scope)).await?;
        sqlx::query("SELECT axioma.seed_org_authority_and_epoch($1,1,$2,$2,1,(extract(epoch from now())*1000)::bigint)")
            .bind(self.org).bind(lineage).execute(tx.conn()).await?;
        tx.commit().await?;
        pool.close().await;
        Ok(())
    }

    /// Require the active placement's current entitlement before admitting traffic.
    pub async fn check_delivery(&self) -> Result<()> {
        let schema = self.schema;
        let q = format!(
            "SELECT 1 FROM {schema}.org_placement p
            JOIN {schema}.cp_account_entitlement e USING(tenant_account_id)
            JOIN {schema}.cp_entitlement_outbox b USING(tenant_account_id,payload_sha256)
            JOIN {schema}.cp_runtime_authority_ledger l ON l.org_id=p.org_id AND l.pod_id=p.pod_id
            WHERE p.org_id=$1 AND p.tenant_account_id=$2 AND p.instance_id=$3 AND p.pod_id=$3
            AND p.freeze_state='ACTIVE' AND NOT l.fenced_pitr_quarantine
            AND e.plane_a_state IN ('VALID','EXPIRING_WARN') AND b.target_pod_id=p.pod_id
            AND b.status='DELIVERED' AND b.envelope_seq=e.last_accepted_envelope_seq"
        );
        sqlx::query(AssertSqlSafe(q))
            .bind(self.org)
            .bind(self.tenant)
            .bind(self.instance)
            .fetch_one(self.cp)
            .await?;
        Ok(())
    }

    /// Verify, apply and acknowledge the placed account snapshot.
    pub async fn entitle(
        &self,
        dp_dsn: &str,
        license_keys: &std::collections::BTreeMap<String, String>,
    ) -> Result<()> {
        let mut keys = TrustedKeyRing::empty();
        for (kid, encoded) in license_keys {
            keys.insert(
                kid,
                aifina_licensing::decode_ed25519_verifying_key_b64(encoded)?,
            );
        }
        // Only the current snapshot bound to this placement may be delivered.
        let schema = self.schema;
        let q = format!("SELECT b.outbox_id,b.envelope_jcs,b.payload_sha256,b.status
            FROM {schema}.cp_account_entitlement e
            JOIN {schema}.cp_entitlement_outbox b USING(tenant_account_id,payload_sha256)
            JOIN {schema}.org_placement p USING(tenant_account_id)
            WHERE p.tenant_account_id=$1 AND p.org_id=$2 AND p.pod_id=$3 AND p.instance_id=$3
              AND p.freeze_state='ACTIVE' AND b.target_pod_id=$3 AND b.envelope_seq=e.last_accepted_envelope_seq
              AND e.plane_a_state IN ('VALID','EXPIRING_WARN')");
        let (id, raw, hash, status): (i64, String, String, String) =
            sqlx::query_as(AssertSqlSafe(q))
                .bind(self.tenant)
                .bind(self.org)
                .bind(self.instance)
                .fetch_one(self.cp)
                .await?;
        let verified = aifina_licensing::verify_installed_axlic(&raw, &keys, None)?;
        let payload = &verified.envelope.payload;
        let local_instance_id = payload
            .plane_a_instance
            .instance_id
            .as_ref()
            .map(|_| self.instance.to_owned());
        if verified.payload_sha256_hex != hash
            || payload.account_id != self.tenant
            || payload.plane_a_instance.instance_id != local_instance_id
        {
            return Err("snapshot binding mismatch".into());
        }
        let config = PgLicensingConfig {
            verifying_keys: keys,
            custom_schema_json: None,
            local_instance_id,
            local_hw_traits: None,
        };
        let store = PgEntitlementStore::try_new(
            PlacementRouter::with_control_plane(self.cp.clone()).into(),
            Some(self.cp.clone()),
            config,
        )?;
        let pool = PgPool::connect(dp_dsn).await?;
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)?
            .as_secs()
            .try_into()?;
        apply_verified_envelope_to_pod_pool(&store, &pool, &verified, now).await?;
        if status == "PENDING" {
            let ack = format!("SELECT {schema}.cp_mark_entitlement_outbox_delivered($1)");
            sqlx::query(AssertSqlSafe(ack))
                .bind(id)
                .execute(self.cp)
                .await?;
        }
        pool.close().await;
        self.check_delivery().await
    }
}
