//! Verified installation binding, organization capability, commercial slot and custody admission.
use crate::{
    ApiState,
    routes::{attendance, catering::PREFIX},
};
use aifina_bridges::sibling::{deal::invalid, denied, unavailable};
use ed25519_dalek::SigningKey;
use aifina_core::{ProblemDetails, TenantCtx, canonicalize_jcs_bytes, scan_json_strict};
use aifina_ports::FileCustodyPort;
use serde::Deserialize;
use serde_json::Value;
use std::sync::Arc;
use aifina_store_sqlite::{
    adapters::{
        catering::{self, Admission},
        sibling::{command_ability, query_ability},
    },
    licensing::SqliteEntitlementStore,
    standalone_db_opener::SqliteLifecycleHost,
};
type Result<T> = std::result::Result<T, ProblemDetails>;
#[derive(Default)]
pub(crate) struct Host {
    pub(crate) bindings: attendance::Host,
    pub(crate) signer: Option<(String, SigningKey)>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    bindings: Value,
    outbound_kid: String,
    outbound_seed_hex: String,
}
impl Host {
    pub(crate) fn configure(&mut self, raw: &[u8]) -> Result<()> {
        scan_json_strict(raw).map_err(invalid)?;
        let c: Config = serde_json::from_slice(raw).map_err(invalid)?;
        if c.outbound_kid.trim().is_empty() {
            return Err(invalid("missing outbound kid"));
        }
        let mut seed = zeroize::Zeroizing::new([0; 32]);
        hex::decode_to_slice(c.outbound_seed_hex, &mut seed[..]).map_err(invalid)?;
        self.bindings
            .configure(&canonicalize_jcs_bytes(&c.bindings).map_err(invalid)?)?;
        self.signer = Some((c.outbound_kid, SigningKey::from_bytes(&seed)));
        Ok(())
    }
}
/// Accounting-core catering bridge entitlement slot (`conf:resto`). Product-scoped
/// external POS/vertical slots live inside external `.axlic` product envelopes and
/// never gate this accounting bridge.
pub(crate) const RESTO_BRIDGE_SLOT: &str = "conf:resto";

impl ApiState {
    /// Attach the native writer, verified licensing store and organization-scoped custody.
    pub fn configure_catering_sqlite(
        &mut self,
        host: Arc<SqliteLifecycleHost>,
        license: SqliteEntitlementStore,
        custody: Arc<dyn FileCustodyPort>,
        config: &[u8],
    ) -> Result<()> {
        if self.placement_router.is_some() || host.is_read_only() {
            return Err(unavailable("catering requires a writable standalone host"));
        }
        self.sibling.catering.configure(config)?;
        self.sibling.catering.bindings.local = Some((host, license));
        self.custody = custody;
        Ok(())
    }

    /// Attach the routed PostgreSQL host configuration and organization-scoped custody
    /// without requiring a local SQLite writer (Cloud / On-Prem PG19 mode).
    pub fn configure_catering_pg(
        &mut self,
        custody: Arc<dyn FileCustodyPort>,
        config: &[u8],
    ) -> Result<()> {
        if self.placement_router.is_none() || self.entitlement_store.is_none() {
            return Err(unavailable(
                "catering PG host requires placement_router and entitlement_store",
            ));
        }
        self.sibling.catering.configure(config)?;
        self.sibling.catering.bindings.local = None;
        self.custody = custody;
        Ok(())
    }
}
pub(crate) async fn admit(
    s: &ApiState,
    ctx: &TenantCtx,
    kid: String,
    path: &str,
    raw: &[u8],
    now: i64,
) -> Result<Admission> {
    let key = match path.strip_prefix(PREFIX) {
        Some("shifts") => catering::SHIFT,
        Some("kitchen-consumption") => catering::KITCHEN,
        Some("inventory-sheets") => catering::INVENTORY,
        Some("valuations") => catering::VALUATE,
        Some("tax-delta") => catering::DELTA,
        Some(rest)
            if rest
                .strip_prefix("status/")
                .is_some_and(|r| !r.is_empty() && !r.contains('/')) =>
        {
            catering::STATUS
        }
        _ => return Err(denied()),
    };
    let ability = command_ability(key)
        .or_else(|| query_ability(key))
        .ok_or_else(denied)?;
    if let Some(p) = s
        .authz
        .evaluate_and_record_trace(ctx, ability, &Default::default(), now)?
        .1
    {
        return Err(p);
    }
    let enabled = if s.placement_router.is_none()
        && let Some((host, license)) = &s.sibling.catering.bindings.local
    {
        let (org, license) = (ctx.org_id.clone(), license.clone());
        host.with_reader(move |db| {
            Ok(license.check_slot_on_conn(db, org.as_str(), RESTO_BRIDGE_SLOT, now))
        })
        .await
        .map_err(unavailable)??
    } else {
        s.entitlement_store
            .as_ref()
            .ok_or_else(|| unavailable("missing licensing store"))?
            .resolve_port_envelope_for_org(ctx)
            .await?
            .enabled_slots
            .contains(RESTO_BRIDGE_SLOT)
    };
    if !enabled {
        return Err(missing_slot());
    }
    let event = crate::wire::parse_json_body_strict(raw)?;
    Admission::verify(ctx, kid, key, &event, &*s.custody).await
}
pub(crate) fn missing_slot() -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.lic.slot_resto_required",
        "Catering configuration is required",
    )
    .with_status(402)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        ApiConfig, build_router,
        wire::{WireSignatureInput, sibling_host},
    };
    use axum::{
        Router,
        body::{Body, to_bytes},
        http::Request,
    };
    use base64::{Engine, engine::general_purpose::STANDARD};
    use ed25519_dalek::Signer;
    use aifina_core::{ActorKind, OrgId};
    use serde_json::json;
    use aifina_store_sqlite::{
        adapters::{
            catering::fixtures::{Error as FixErr, ORG, custody, seed_with_archives, shift},
            coa, journal, settlement,
        },
        licensing::{self, SqliteLicensingConfig},
        local_vault_cas_adapter::LocalVaultCasAdapter,
    };
    use aifina_testkit::license::{signed_license, test_signing_key};
    use tower::ServiceExt;

    const NOW: i64 = 1_800_000_000;

    struct Harness {
        _dir: tempfile::TempDir,
        state: Arc<ApiState>,
        host: Arc<SqliteLifecycleHost>,
        cas: Arc<LocalVaultCasAdapter>,
        app: Router,
    }

    impl Harness {
        async fn new(active_slots: &[&str]) -> std::result::Result<Self, FixErr> {
            let mut s = ApiState::new(ApiConfig::default(), Default::default());
            let (dir, host) = sibling_host::configure(&mut s).await?;
            let cas = Arc::new(LocalVaultCasAdapter::new(
                dir.path().join("cas"),
                [8; 32].into(),
            )?);
            let sk = test_signing_key();
            let vk = sk.verifying_key();
            let reader_sk = SigningKey::from_bytes(&[7; 32]);
            let reader_vk = reader_sk.verifying_key();
            let mut ring = aifina_licensing::TrustedKeyRing::empty();
            ring.insert("axioma-lic-ed25519-2026-q4", vk);
            let license = SqliteEntitlementStore::try_new(SqliteLicensingConfig {
                verifying_keys: ring,
                custom_schema_json: None,
                local_instance_id: None,
                local_hw_traits: None,
            })?;
            let config = json!({
                "bindings": {
                    "pos": {
                        "key": STANDARD.encode(vk.as_bytes()),
                        "persona": "chief_accountant",
                        "actor_id": "usr_01J00000000000000000000001",
                        "tenant_id": "ten_01J00000000000000000000001",
                        "org_id": ORG
                    },
                    "reader": {
                        "key": STANDARD.encode(reader_vk.as_bytes()),
                        "persona": "owner",
                        "actor_id": "usr_01J00000000000000000000002",
                        "tenant_id": "ten_01J00000000000000000000001",
                        "org_id": ORG
                    }
                },
                "outbound_kid": "issuer",
                "outbound_seed_hex": hex::encode([9; 32])
            });
            s.configure_catering_sqlite(
                host.clone(),
                license.clone(),
                cas.clone(),
                &canonicalize_jcs_bytes(&config)?,
            )?;
            s.set_clock_override_epoch_secs(Some(NOW));
            s.authz.grant_role(
                aifina_authz::UserRoleAssignment {
                    id: "catering-reader".into(),
                    org_id: OrgId::parse(ORG)?,
                    user_id: "usr_01J00000000000000000000002".into(),
                    role_id: "builtin.owner".into(),
                    valid_from_secs: 0,
                    valid_to_secs: None,
                    granted_by: "owner".into(),
                    grant_reason: "catering read-only check".into(),
                },
                aifina_authz::SodGovernanceMode::SoloFasttrack,
            )?;
            s.authz.with_lock(|a| {
                a.direction_scopes.insert(
                    (ORG.into(), "usr_01J00000000000000000000002".into()),
                    vec!["*".into()],
                );
                Ok(())
            })?;
            let tx = host.begin_immediate_write().await?;
            let db = tx.conn()?;
            coa::apply_coa_dimensions_migration(db)?;
            journal::apply_journal_migration(db)?;
            settlement::apply_settlement_migration(db)?;
            aifina_licensing::apply_sqlite_licensing_migrations(db)?;
            let base = aifina_pack_ru_pack_builder::release_candidate::prepare_release(
                "2026.10.0",
                vec![],
            )?;
            let (manifest, _) = base.parse()?;
            let overlay = aifina_pack_ru_pack_builder::release_candidate::prepare_catering_region(
                &manifest,
                "RU-30",
                2025,
                aifina_core::Money::new(6_000_000, aifina_core::CurrencyCode::RUB)?,
                "published",
            )?;
            seed_with_archives(db, &base, &overlay, "6000000")?;
            if !active_slots.is_empty() {
                let mut env: Value = serde_json::from_str(&signed_license(&sk)?)?;
                let payload = &mut env["envelope"]["payload"];
                payload["planeCTariffler"]["activeSlots"] = json!(active_slots);
                env["envelope"]["signatureEd25519"] =
                    json!(STANDARD.encode(sk.sign(&canonicalize_jcs_bytes(payload)?).to_bytes()));
                let (mut ctx, _) = s.sibling.catering.bindings.context(
                    &s,
                    "pos",
                    aifina_core::CommandReceiptId::generate(),
                    NOW,
                )?;
                ctx.actor_kind = ActorKind::Human;
                license
                    .activate_axlic_on_conn(db, &ctx, &env["envelope"].to_string(), NOW)
                    .map_err(|e| format!("{e:?}"))?;
            }
            tx.commit()?;
            let state = Arc::new(s);
            let app = build_router(state.clone());
            Ok(Self {
                _dir: dir,
                state,
                host,
                cas,
                app,
            })
        }

        async fn send(
            &self,
            route: &str,
            body: &Value,
            kid: &str,
            nonce: u8,
        ) -> std::result::Result<(u16, Value), FixErr> {
            let path = format!("{PREFIX}{route}");
            let method = if body.is_null() { "GET" } else { "POST" };
            let raw = canonicalize_jcs_bytes(body)?;
            let signer = if kid == "reader" {
                SigningKey::from_bytes(&[7; 32])
            } else {
                test_signing_key()
            };
            let sig = WireSignatureInput {
                method,
                target: &path,
                timestamp_secs: NOW,
                nonce: &format!("catering-admission-{nonce}"),
                jcs_body: &raw,
            }
            .header_value(kid, &signer);
            let resp = self
                .app
                .clone()
                .oneshot(
                    Request::builder()
                        .method(method)
                        .uri(path)
                        .header("X-Axioma-Wire-Signature", sig)
                        .header("Idempotency-Key", format!("catering-admission-key-{nonce}"))
                        .header("Content-Type", "application/json")
                        .body(if body.is_null() {
                            Body::empty()
                        } else {
                            Body::from(raw)
                        })?,
                )
                .await?;
            Ok((
                resp.status().as_u16(),
                serde_json::from_slice(&to_bytes(resp.into_body(), 65_536).await?)?,
            ))
        }

        async fn counts(&self) -> std::result::Result<(i64, i64), FixErr> {
            let tx = self.host.begin_immediate_write().await?;
            let pair = tx.conn()?.query_row(
                "SELECT (SELECT count(*) FROM cmd_receipt), (SELECT count(*) FROM resto_shift_report)",
                [],
                |r| r.try_into(),
            )?;
            Ok(pair)
        }
    }

    #[tokio::test]
    async fn receiver_admission_is_independent_of_venue_profile_and_checks_role()
    -> std::result::Result<(), FixErr> {
        assert_eq!(RESTO_BRIDGE_SLOT, "conf:resto");

        // 1. Both enabled (receiver has conf:resto only, no external POS/venue slot):
        //    write allowed for chief_accountant, write denied (403) for read-only owner,
        //    read (tax-delta) allowed for owner.
        let both = Harness::new(&["app:accounting", "conf:resto"]).await?;
        let orig = custody(&*both.cas, &aifina_core::OrgId::parse(ORG)?, shift()).await?;
        let (st_role_denied, err_role) = both.send("shifts", &orig, "reader", 1).await?;
        assert_eq!(st_role_denied, 403, "{err_role}");
        assert_eq!(both.counts().await?, (0, 0));

        let (st_ok, resp_ok) = both.send("shifts", &orig, "pos", 2).await?;
        assert_eq!(st_ok, 200, "{resp_ok}");
        assert_eq!(both.counts().await?, (1, 1));

        // 2. Closed shift fact remains independently readable under conf:resto even without new sales.
        let (st_delta, delta_ok) = both
            .send("tax-delta?year=2026", &Value::Null, "reader", 3)
            .await?;
        assert_eq!(st_delta, 200, "{delta_ok}");
        let (ctx_pos, _) = both.state.sibling.catering.bindings.context(
            &both.state,
            "pos",
            aifina_core::CommandReceiptId::generate(),
            NOW,
        )?;
        let raw_orig = canonicalize_jcs_bytes(&orig)?;
        let _reconciled = admit(
            &both.state,
            &ctx_pos,
            "pos".into(),
            &format!("{PREFIX}shifts"),
            &raw_orig,
            NOW,
        )
        .await?;
        assert_eq!(both.counts().await?, (1, 1));

        // 3. Only venue active (receiver has conf:enterprise, NOT conf:resto):
        //    rejects with 402 aifina.lic.slot_resto_required, 0 writes, custody original intact.
        let no_bridge = Harness::new(&["app:accounting", "conf:enterprise"]).await?;
        let held = custody(&*no_bridge.cas, &OrgId::parse(ORG)?, shift()).await?;
        let (st_no_slot, err_slot) = no_bridge.send("shifts", &held, "pos", 4).await?;
        assert_eq!(st_no_slot, 402, "{err_slot}");
        assert_eq!(err_slot["code"], "aifina.lic.slot_resto_required");
        assert_eq!(no_bridge.counts().await?, (0, 0));
        // Saved original in custody stays verifiable for later reconciliation.
        let (ctx_held, _) = no_bridge.state.sibling.catering.bindings.context(
            &no_bridge.state,
            "pos",
            aifina_core::CommandReceiptId::generate(),
            NOW,
        )?;
        Admission::verify(
            &ctx_held,
            "pos".into(),
            catering::SHIFT,
            &held,
            &*no_bridge.cas,
        )
        .await?;

        // 4. Both disabled (no active slots): rejects with 402, 0 new effects.
        let neither = Harness::new(&[]).await?;
        let held_none = custody(&*neither.cas, &OrgId::parse(ORG)?, shift()).await?;
        let (st_none, err_none) = neither.send("shifts", &held_none, "pos", 5).await?;
        assert_eq!(st_none, 402, "{err_none}");
        assert_eq!(err_none["code"], "aifina.lic.slot_resto_required");
        assert_eq!(neither.counts().await?, (0, 0));

        Ok(())
    }
}
