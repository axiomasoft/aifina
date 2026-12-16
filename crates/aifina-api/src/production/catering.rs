//! Verified installation binding, organization capability, commercial slot and custody admission.
use crate::{
    ApiState,
    routes::{attendance, catering::PREFIX},
};
use aifina_bridges::sibling::{deal::invalid, denied, unavailable};
use aifina_core::{ProblemDetails, TenantCtx, canonicalize_jcs_bytes, scan_json_strict};
use aifina_ports::FileCustodyPort;
use aifina_store_sqlite::{
    adapters::{
        catering::{self, Admission},
        sibling::{command_ability, query_ability},
    },
    licensing::SqliteEntitlementStore,
    standalone_db_opener::SqliteLifecycleHost,
};
use ed25519_dalek::SigningKey;
use serde::Deserialize;
use serde_json::Value;
use std::sync::Arc;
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
