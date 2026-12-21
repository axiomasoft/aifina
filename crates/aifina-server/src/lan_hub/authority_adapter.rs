//! One local control plane and data plane. Only the provisioning command has DDL access.
use super::{Result, key, managed_pg19, pairing, tls_spki_binding};
use aifina_api::{ApiState, PgServerConfig};
use aifina_core::{
    ActorKind, CommandReceiptId, OrgId, PrefixedUlid, SessionId, TenantCtx, TenantId,
    canonicalize_jcs_string,
};
use aifina_licensing::{TrustedKeyRing, VerifiedAxlicEnvelope, verify_installed_axlic};
use aifina_ports::{CommandBus, CommandEnvelope};
use aifina_store_pg::{PgCommandBus, control_plane::office::OfficePlacement};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use ed25519_dalek::SigningKey;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{fs, path::PathBuf, sync::Arc};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Office {
    host: String,
    instance: String,
    pg_port: u16,
    org: OrgId,
    name: String,
    jurisdiction: String,
    currency: String,
    numeric_code: String,
    minor_exponent: i64,
    staff: Vec<pairing::Employee>,
    portal: Option<String>,
}

pub(crate) struct LocalLanAuthorityAdapter {
    home: PathBuf,
    office: Office,
    identity: SigningKey,
    session_key: SigningKey,
    license: VerifiedAxlicEnvelope,
    ctx: TenantCtx,
}

impl LocalLanAuthorityAdapter {
    pub(crate) fn load(home: PathBuf) -> Result<Self> {
        let office: Office = serde_json::from_slice(&fs::read(home.join("hub.json"))?)?;
        PrefixedUlid::parse_with_prefix("inst", &office.instance)?;
        if let Some(portal) = &office.portal {
            let url = reqwest::Url::parse(portal)?;
            if url.scheme() != "https" || url.host_str().is_none() {
                return Err("invalid portal origin".into());
            }
        }
        let identity = key(&home, "identity", false)?;
        let keys = TrustedKeyRing::from_json_str(&fs::read_to_string(home.join("issuer.json"))?)?;
        let raw = fs::read_to_string(home.join("hub.axlic"))?;
        let license = verify_installed_axlic(&raw, &keys, None)?;
        let p = &license.envelope.payload;
        let wire: Value = serde_json::from_str(&license.envelope_jcs)?;
        if p.plane_a_instance.instance_id.as_deref() != Some(&office.instance)
            || wire["payload"]["planeAInstance"]["hubIdentityPubKey"]
                != STANDARD.encode(identity.verifying_key().as_bytes())
        {
            return Err("409 KEY_ALREADY_BOUND".into());
        }
        let admin = office
            .staff
            .iter()
            .find(|u| u.role == "instance_admin")
            .ok_or("missing local administrator")?;
        let ctx = TenantCtx {
            org_id: office.org.clone(),
            tenant_id: TenantId::parse(&p.account_id)?,
            actor_id: admin.actor.clone(),
            actor_kind: ActorKind::Human,
            session_id: SessionId::generate(),
            active_role_id: admin.role.clone(),
            policy_epoch: 1,
            staff_epoch: 1,
            correlation_id: CommandReceiptId::generate(),
            visible_direction_ids: "*".into(),
            read_sensitive: false,
            operational_unit_id: None,
            scope_attrs: Default::default(),
        };
        let session_key = key(&home, "sessions", false)?;
        Ok(Self {
            home,
            office,
            identity,
            session_key,
            license,
            ctx,
        })
    }

    pub(crate) fn config(&self) -> Result<PgServerConfig> {
        let dsn = |role: &str| -> Result<String> {
            let pw = fs::read_to_string(self.home.join(role))?;
            if hex::decode(&pw)?.len() != 32 {
                return Err("invalid PG credential".into());
            }
            Ok(format!(
                "postgres://{role}:{pw}@127.0.0.1:{}/postgres",
                self.office.pg_port
            ))
        };
        Ok(PgServerConfig {
            cp_dsn: dsn("aifina_cp_runtime")?,
            cp_entitlement_applier_dsn: Some(dsn("cp_entitlement_applier")?),
            default_pod_id: Some(self.office.instance.clone()),
            default_pod_rw_dsn: Some(dsn("aifina_runtime")?),
            default_pod_worker_dsn: Some(dsn("aifina_worker")?),
            local_instance_id: Some(self.office.instance.clone()),
            pii_worm_history_path: Some(self.home.join("destruction-history.jcs")),
            pii_retention_keyring_path: Some(self.home.join("retention.jcs")),
            pii_db_data_dir: Some(self.home.with_file_name("pgdata")),
            cp_authority_signing_key_path: Some(self.home.join("authority")),
            partner_assertion_signing_key_path: Some(self.home.join("assertion")),
            axlic_verifying_keys_path: Some(self.home.join("issuer.json")),
            ..Default::default()
        })
    }

    pub(crate) async fn provision(&self) -> Result<bool> {
        let o = &self.office;
        managed_pg19::provision(
            &self.home,
            &self.ctx,
            OfficePlacement {
                instance: &o.instance,
                pg_port: o.pg_port,
                name: &o.name,
                jurisdiction: &o.jurisdiction,
                currency: &o.currency,
                numeric_code: &o.numeric_code,
                minor_exponent: o.minor_exponent,
            },
        )
        .await
    }

    pub(crate) fn configure(&self, state: &mut ApiState) -> Result<()> {
        pairing::configure(
            state,
            self.ctx.tenant_id.clone(),
            self.office.org.clone(),
            &self.office.staff,
            &self.session_key,
        )
    }

    // Only the explicit, filesystem-privileged installer invokes offline activation.
    // The HTTP process never assumes an employee identity to install or renew a license.
    pub(crate) async fn admit(&self, api: &ApiState, install: bool) -> Result<()> {
        let router = api.placement_router.as_ref().ok_or("missing placement")?;
        let route = router.resolve(self.office.org.as_str()).await?;
        if route.pod_id != self.office.instance
            || router
                .lookup_tenant_id_for_org(self.office.org.as_str())
                .await?
                .as_deref()
                != Some(self.ctx.tenant_id.as_str())
        {
            return Err("local placement mismatch".into());
        }
        let store = api
            .entitlement_store
            .as_ref()
            .ok_or("missing license store")?;
        if install {
            let bus = PgCommandBus::new(router.clone(), api.admission_control.clone())
                .with_entitlement_store(store.clone());
            let receipt = bus
                .dispatch(
                    &self.ctx,
                    CommandEnvelope {
                        command_key: "lic.envelope.override".into(),
                        idempotency_key: self.license.envelope.payload.envelope_id.clone(),
                        payload: json!({"rawAxlicJson":self.license.envelope_jcs}),
                    },
                )
                .await?;
            let saved = aifina_store_pg::licensing::state_apply::office_receipt(
                store,
                &self.ctx,
                jiff::Timestamp::now().as_second(),
            )
            .await?;
            if saved != self.license.envelope_jcs {
                return Err("conflicting installed license".into());
            }
            println!(
                "{}",
                canonicalize_jcs_string(
                    &json!({"replayed":receipt.idempotency_replayed,"envelope":saved})
                )?
            );
        }
        let diag = store
            .diagnose_for_org(&self.ctx, jiff::Timestamp::now().as_second())
            .await?;
        if diag.payload_sha256.as_deref() != Some(&self.license.payload_sha256_hex) {
            return Err("local entitlement mismatch".into());
        }
        Ok(())
    }

    pub(crate) fn transport(
        self,
        api: Arc<ApiState>,
    ) -> Result<(tokio_rustls::TlsAcceptor, axum::Router)> {
        let (tls, binding) = tls_spki_binding::issue(
            &self.home,
            &self.office.instance,
            &self.office.host,
            &self.identity,
            jiff::Timestamp::now().as_second(),
        )?;
        let routes = pairing::routes(
            self.home,
            binding,
            api,
            self.office.staff,
            self.session_key,
            self.office.host,
            self.office.portal,
        )?;
        Ok((tls, routes))
    }

    pub(crate) async fn healthcheck(&self, port: u16) -> Result<()> {
        let binding: tls_spki_binding::SignedBinding =
            serde_json::from_slice(&fs::read(self.home.join("binding.json"))?)?;
        let host = &self.office.host;
        let client = binding.client(
            &self.office.instance,
            &self.identity.verifying_key(),
            host,
            ([127, 0, 0, 1], port).into(),
            jiff::Timestamp::now().as_second(),
        )?;
        if client
            .get(format!("https://{host}:{port}/healthz"))
            .send()
            .await?
            .status()
            != 200
        {
            return Err("hub health check failed".into());
        }
        Ok(())
    }
}
