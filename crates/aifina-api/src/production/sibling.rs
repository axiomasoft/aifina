//! Sibling trust configuration and admission shared by REST and MCP.
use crate::ApiState;
use aifina_bridges::sibling::{
    Claim, Identity, Placement, SiblingAdmission, VerifiedLaunch, denied, unavailable, uuid_v7,
};
use aifina_core::{CommandReceiptId, ProblemDetails, SessionId, TenantCtx, scan_json_strict};
use aifina_store_pg::adapters::sibling as pg;
use aifina_store_sqlite::{adapters::sibling as sqlite, standalone_db_opener::SqliteLifecycleHost};
use serde::Deserialize;
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

#[derive(Default)]
pub(crate) struct SiblingHost {
    pub(crate) policy: aifina_bridges::sibling::SiblingPolicy,
    pub(crate) procurement: crate::routes::procurement::Host,
    pub(crate) attendance: crate::routes::attendance::Host,
    pub(crate) catering: super::catering::Host,
    placements: Vec<Placement>,
    pub(crate) sqlite: Option<Arc<SqliteLifecycleHost>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    #[serde(default = "default_issuers")]
    allowed_issuers: Vec<String>,
    keys: HashMap<String, String>,
    placements: Vec<Placement>,
}

fn default_issuers() -> Vec<String> {
    aifina_bridges::sibling::SiblingPolicy::default().allowed_issuers
}

impl ApiState {
    /// Attach the standalone host writer and its trusted placements before serving sibling requests.
    pub async fn configure_sibling_sqlite(
        &mut self,
        host: Arc<SqliteLifecycleHost>,
        placements: Vec<Placement>,
    ) -> Result<(), ProblemDetails> {
        if self.placement_router.is_some() || host.is_read_only() {
            return Err(unavailable("sibling requires a standalone writer"));
        }
        validate(&placements)?;
        sqlite::check_registry(&host).await?;
        self.sibling.placements = placements;
        self.reghub_capabilities.get_or_insert_with(|| {
            crate::routes::reghub::CapabilityTokenStore::sqlite(host.clone())
        });
        self.sibling.sqlite = Some(host);
        Ok(())
    }

    pub(super) async fn configure_sibling_pg(
        &mut self,
        cp: &aifina_store_pg::PgPool,
    ) -> Result<(), ProblemDetails> {
        if let Some(path) = std::env::var_os("AIFINA_PROCUREMENT_CONFIG") {
            self.sibling
                .procurement
                .configure(&std::fs::read(path).map_err(unavailable)?)?;
        }
        if let Some(path) = std::env::var_os("AIFINA_CATERING_CONFIG") {
            self.sibling
                .catering
                .configure(&std::fs::read(path).map_err(unavailable)?)?;
        }
        if let Some(path) = std::env::var_os("AIFINA_ATTENDANCE_CONFIG") {
            self.sibling
                .attendance
                .configure(&std::fs::read(path).map_err(unavailable)?)?;
        }
        let Some(path) = std::env::var_os("AIFINA_SIBLING_CONFIG") else {
            return Ok(());
        };
        let raw = std::fs::read(path).map_err(unavailable)?;
        scan_json_strict(&raw).map_err(unavailable)?;
        let config: Config = serde_json::from_slice(&raw).map_err(unavailable)?;
        if config.keys.is_empty() || config.keys.keys().any(|kid| kid.trim().is_empty()) {
            return Err(unavailable("missing sibling key"));
        }
        validate(&config.placements)?;
        pg::check_registry(cp).await?;
        for (kid, b64) in config.keys {
            let key =
                aifina_licensing::decode_ed25519_verifying_key_b64(&b64).map_err(unavailable)?;
            self.sibling_verifying_keys.insert(kid, key);
        }
        self.sibling.policy.allowed_issuers = config.allowed_issuers;
        self.sibling.placements = config.placements;
        Ok(())
    }
}

fn validate(placements: &[Placement]) -> Result<(), ProblemDetails> {
    let mut pairs = HashSet::new();
    if placements.is_empty() {
        return Err(unavailable("missing sibling placement"));
    }
    for scope in placements {
        aifina_org::ExternalSystemCode::parse(&scope.external_system).map_err(unavailable)?;
        uuid_v7(&scope.account_id).map_err(unavailable)?;
        uuid_v7(&scope.company_id).map_err(unavailable)?;
        if !pairs.insert((&scope.account_id, &scope.company_id)) {
            return Err(unavailable("ambiguous sibling placement"));
        }
    }
    Ok(())
}

impl SiblingAdmission for ApiState {
    async fn admit(
        &self,
        launch: VerifiedLaunch,
        now_ms: i64,
        correlation_id: CommandReceiptId,
    ) -> Result<(TenantCtx, aifina_bridges::sibling::saga::Subject), ProblemDetails> {
        let c = launch.claims();
        let mut scopes = self
            .sibling
            .placements
            .iter()
            .filter(|p| match launch.identity() {
                Identity::External => p.account_id == c.account_id && p.company_id == c.company_id,
                Identity::Local(tenant, org, _) => &p.tenant_id == tenant && &p.org_id == org,
            });
        let scope = scopes.next().ok_or_else(denied)?;
        if scopes.next().is_some() {
            return Err(denied());
        }
        let router = self.placement_router.as_deref();
        let local = self.sibling.sqlite.as_deref();
        let actor = if let Some(router) = router {
            pg::resolve(router, scope, &launch, now_ms).await?
        } else if let Some(host) = local {
            sqlite::resolve(host, scope, &launch, now_ms).await?
        } else {
            return Err(unavailable("missing sibling store"));
        };
        let mut principals = scope.principals.iter().filter(|p| {
            p.actor_id == actor && p.actor_kind == launch.actor_kind() && p.role == c.active_role_id
        });
        let grant = principals.next().ok_or_else(denied)?;
        let staff_epoch = self.current_staff_epoch(&actor);
        if principals.next().is_some() || staff_epoch != grant.staff_epoch {
            return Err(denied());
        }
        let session_id = SessionId::generate();
        let (persona, read_sensitive) = self.authz.resolve_session_persona_rights(
            &scope.org_id,
            actor.as_str(),
            launch.actor_kind(),
            session_id.as_str(),
            &grant.persona,
            now_ms.div_euclid(1000),
        )?;
        let policy_epoch = self.current_policy_epoch(&scope.org_id);
        launch.check_epoch(policy_epoch)?;
        let claim = Claim {
            jti: &c.jti,
            sibling_policy_epoch: c.sibling_policy_epoch,
            correlation_id: &correlation_id,
        };
        if let Some(cp) = router.and_then(|r| r.cp_pool()) {
            pg::claim(cp, &claim, now_ms).await?;
        } else if let Some(host) = local {
            sqlite::claim(host, &claim, now_ms).await?;
        } else {
            return Err(unavailable("missing sibling replay store"));
        }
        // Re-verify live staff and policy epochs after async replay claim so no stale TenantCtx escapes.
        if self.current_staff_epoch(&actor) != staff_epoch {
            return Err(denied());
        }
        let post_policy_epoch = self.current_policy_epoch(&scope.org_id);
        launch.check_epoch(post_policy_epoch)?;
        if post_policy_epoch != policy_epoch {
            return Err(ProblemDetails::from_code(
                "axioma.auth.policy_epoch_stale",
                "policy epoch changed during sibling admission",
            )
            .with_status(409));
        }
        tracing::info!(%correlation_id, sibling_policy_epoch=c.sibling_policy_epoch, policy_epoch, org_id=%scope.org_id, actor_id=%actor,"Sibling launch admitted");
        Ok((
            TenantCtx {
                tenant_id: scope.tenant_id.clone(),
                org_id: scope.org_id.clone(),
                actor_id: actor,
                actor_kind: launch.actor_kind(),
                session_id,
                active_role_id: persona.as_str().into(),
                policy_epoch,
                staff_epoch,
                correlation_id,
                visible_direction_ids: String::new(),
                read_sensitive,
                operational_unit_id: None,
                scope_attrs: Default::default(),
            },
            aifina_bridges::sibling::saga::Subject::admitted(&launch, scope),
        ))
    }
}
