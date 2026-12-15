//! Cluster administration and CP operations. Tenant data is handled by the licensing store.
use crate::{Result, protocol::Order, runtime::Host};
use aifina_licensing::TrustedKeyRing;
use aifina_store_pg::{
    PgEntitlementStore, PgLicensingConfig, PlacementRouter, TenantPrologueCtx, TenantTx,
    TenantTxPrologue, licensing::state_apply::apply_verified_envelope_to_pod_pool,
};
use sqlx::{AssertSqlSafe, PgPool};
use std::time::{SystemTime, UNIX_EPOCH};

impl Host {
    pub(super) async fn database(&self, o: &Order, replay: bool) -> Result<()> {
        let db = o.database();
        let ddl: String =
            sqlx::query_scalar("SELECT format('CREATE DATABASE %I TEMPLATE %I',$1::text,$2::text)")
                .bind(&db)
                .bind(&self.config.template_db)
                .fetch_one(&self.cp)
                .await?;
        match sqlx::raw_sql(AssertSqlSafe(ddl)).execute(&self.cp).await {
            Ok(_) => Ok(()),
            Err(sqlx::Error::Database(e)) if replay && e.code().as_deref() == Some("42P04") => {
                sqlx::query("SELECT 1 FROM pg_database WHERE datname=$1 AND datdba=current_user::regrole AND datallowconn")
                    .bind(db).fetch_one(&self.cp).await?;
                Ok(())
            }
            Err(e) => Err(e.into()),
        }
    }

    pub(super) async fn placement(&self, o: &Order) -> Result<()> {
        let q = format!(
            "SELECT {}.commit_dedicated_placement($1,$2,$3,$4)",
            o.release.control_plane_schema
        );
        sqlx::query(AssertSqlSafe(q))
            .bind(&o.tenant_id)
            .bind(&o.org_id)
            .bind(&o.instance_id)
            .bind(o.database())
            .execute(&self.cp)
            .await?;
        let sql = format!("SELECT origin_lineage_id FROM {}.cp_runtime_authority_ledger
              WHERE org_id=$1 AND pod_id=$2 AND expected_writer_epoch=1 AND NOT fenced_pitr_quarantine", o.release.control_plane_schema);
        let lineage: String = sqlx::query_scalar(AssertSqlSafe(sql))
            .bind(&o.org_id)
            .bind(&o.instance_id)
            .fetch_one(&self.cp)
            .await?;
        let pool = PgPool::connect(
            &self
                .config
                .migration_dsn
                .replace("{database}", &o.database()),
        )
        .await?;
        let scope = TenantPrologueCtx {
            tenant_id: o.tenant_id.to_owned(),
            org_id: o.org_id.to_owned(),
            actor_id: "sys:host-deployer".into(),
            active_persona: "instance_admin".into(),
            visible_direction_ids: String::new(),
            read_sensitive: false,
            sandbox: false,
            placement_epoch: 1,
        };
        let mut tx = TenantTx::begin(&pool, TenantTxPrologue::write(scope)).await?;
        sqlx::query("SELECT axioma.seed_org_authority_and_epoch($1,1,$2,$2,1,(extract(epoch from now())*1000)::bigint)")
            .bind(&o.org_id).bind(lineage).execute(tx.conn()).await?;
        tx.commit().await?;
        pool.close().await;
        Ok(())
    }

    pub(super) async fn check_delivery(&self, o: &Order) -> Result<()> {
        let schema = &o.release.control_plane_schema;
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
            .bind(&o.org_id)
            .bind(&o.tenant_id)
            .bind(&o.instance_id)
            .fetch_one(&self.cp)
            .await?;
        Ok(())
    }

    pub(super) async fn entitle(&self, o: &Order) -> Result<()> {
        let mut keys = TrustedKeyRing::empty();
        for (kid, encoded) in &self.config.license_keys {
            keys.insert(
                kid,
                aifina_licensing::decode_ed25519_verifying_key_b64(encoded)?,
            );
        }
        // Only the current snapshot bound to this placement may be delivered.
        let schema = &o.release.control_plane_schema;
        let q = format!("SELECT b.outbox_id,b.envelope_jcs,b.payload_sha256,b.status
            FROM {schema}.cp_account_entitlement e
            JOIN {schema}.cp_entitlement_outbox b USING(tenant_account_id,payload_sha256)
            JOIN {schema}.org_placement p USING(tenant_account_id)
            WHERE p.tenant_account_id=$1 AND p.org_id=$2 AND p.pod_id=$3 AND p.instance_id=$3
              AND p.freeze_state='ACTIVE' AND b.target_pod_id=$3 AND b.envelope_seq=e.last_accepted_envelope_seq
              AND e.plane_a_state IN ('VALID','EXPIRING_WARN')");
        let (id, raw, hash, status): (i64, String, String, String) =
            sqlx::query_as(AssertSqlSafe(q))
                .bind(&o.tenant_id)
                .bind(&o.org_id)
                .bind(&o.instance_id)
                .fetch_one(&self.cp)
                .await?;
        let verified = aifina_licensing::parse_and_verify_axlic(&raw, &keys, None)?;
        let payload = &verified.envelope.payload;
        let local_instance_id = payload
            .plane_a_instance
            .instance_id
            .as_ref()
            .map(|_| o.instance_id.to_owned());
        if verified.payload_sha256_hex != hash
            || payload.account_id != o.tenant_id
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
        let dsn = self.config.dp_dsn.replace("{database}", &o.database());
        let pool = PgPool::connect(&dsn).await?;
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)?
            .as_secs()
            .try_into()?;
        apply_verified_envelope_to_pod_pool(&store, &pool, &verified, now).await?;
        if status == "PENDING" {
            let ack = format!("SELECT {schema}.cp_mark_entitlement_outbox_delivered($1)");
            sqlx::query(AssertSqlSafe(ack))
                .bind(id)
                .execute(&self.cp)
                .await?;
        }
        pool.close().await;
        self.check_delivery(o).await
    }
}
