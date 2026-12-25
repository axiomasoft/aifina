//! Production bank wiring. Proxyma receives only fixed, pinned routes over mTLS.
pub(super) use crate::adapters::payroll_egress::PinnedGateway as Gateway;
use crate::{adapters::payroll_egress::PayrollGateway, router::ApiState};
use aifina_core::{ProblemDetails, TenantCtx};
use aifina_licensing::TrustedKeyRing;
use aifina_ports::BoxFuture;
use aifina_store_pg::treasury::PgBankStore;
use aifina_store_sqlite::engines::bank::proxyma::{DRAFT_APPROVAL, Proxyma, deliver};
use aifina_treasury::sync_worker::{BankTransport, BankWorkStore, Reply, Reservation};
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Arc, atomic::AtomicU64},
};

pub(crate) fn unavailable() -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.bank.unavailable",
        "bank gateway configuration unavailable",
    )
    .with_status(503)
}
pub(crate) struct BankRuntime {
    pub(crate) preflight_dir: PathBuf,
    pub(super) payment_mfa_keys: TrustedKeyRing,
    pub(super) keys: TrustedKeyRing,
    pub(super) invalid_webhook_signatures: AtomicU64,
    pub(crate) store: Arc<dyn BankWorkStore>,
    pub(super) transport: Arc<Proxyma>,
}
impl BankRuntime {
    pub(crate) fn open(path: &Path, store: PgBankStore) -> Result<Arc<Self>, ProblemDetails> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase", deny_unknown_fields)]
        struct Config {
            gateway_config: PathBuf,
            #[serde(default)]
            preflight_dir: Option<PathBuf>,
            endpoint: String,
            pin: String,
            webhook_keys: BTreeMap<String, String>,
            #[serde(default)]
            payment_mfa_keys: BTreeMap<String, String>,
        }
        let config: Config =
            serde_json::from_slice(&std::fs::read(path).map_err(|_| unavailable())?)
                .map_err(|_| unavailable())?;
        let url = reqwest::Url::parse(&config.endpoint).map_err(|_| unavailable())?;
        if url.scheme() != "https"
            || url.host().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
            || config.pin.len() != 64
            || !config.pin.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err(unavailable());
        }
        let gateway = PayrollGateway::open(
            &path
                .parent()
                .unwrap_or(Path::new("."))
                .join(config.gateway_config),
        )?;
        let keys = TrustedKeyRing::from_json_str(
            &aifina_core::canonicalize_jcs_string(&config.webhook_keys)
                .map_err(|_| unavailable())?,
        )?;
        Ok(Arc::new(Self {
            payment_mfa_keys: if config.payment_mfa_keys.is_empty() {
                TrustedKeyRing::empty()
            } else {
                TrustedKeyRing::from_json_str(
                    &aifina_core::canonicalize_jcs_string(&config.payment_mfa_keys)
                        .map_err(|_| unavailable())?,
                )?
            },
            preflight_dir: path.parent().unwrap_or(Path::new(".")).join(
                config
                    .preflight_dir
                    .unwrap_or_else(|| "payee-preflight".into()),
            ),
            keys,
            invalid_webhook_signatures: AtomicU64::new(0),
            store: Arc::new(store),
            transport: Arc::new(Proxyma {
                egress: Arc::new(Gateway(gateway)),
                endpoint: config.endpoint,
                pin: config.pin,
            }),
        }))
    }
    pub(crate) fn wake(self: Arc<Self>, s: Arc<ApiState>, ctx: TenantCtx, key: String) {
        let approval = DRAFT_APPROVAL.try_with(Clone::clone).ok().flatten();
        tokio::spawn(DRAFT_APPROVAL.scope(approval, async move {
            let transport = WriterTransport(&s, self.transport.as_ref());
            if let Err(e) = deliver(self.store.as_ref(), &transport, &ctx, &key).await {
                tracing::warn!(org=%ctx.org_id,code=%e.code,"bank job requires reconciliation");
            }
        }));
    }
}
struct WriterTransport<'a>(&'a ApiState, &'a dyn BankTransport);
impl BankTransport for WriterTransport<'_> {
    fn exchange<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        w: &'a Reservation,
        now: i64,
    ) -> BoxFuture<'a, Result<Reply, ProblemDetails>> {
        Box::pin(async move {
            if self.0.placement_router.is_some() || self.0.is_authority_enforcement_enabled() {
                self.0
                    .verify_authority_boot_admission(ctx, 0, None, now)
                    .await?;
            }
            if matches!(
                w.operation,
                aifina_treasury::sync_worker::Operation::Draft { .. }
            ) {
                self.0.authz.with_lock(|st| {
                    if st.ai_delegated_sessions.contains(ctx.session_id.as_str()) {
                        Err(ProblemDetails::from_code(
                            "aifina.auth.ai_execution_forbidden",
                            "AI-delegated session",
                        ))
                    } else {
                        Ok(())
                    }
                })?;
            }
            self.1.exchange(ctx, w, now).await
        })
    }
}

impl ApiState {
    /// Configure an embedded PG host with a pinned draft gateway and enrolled issuers.
    pub fn configure_payment_gateway(
        &mut self,
        proxy: Proxyma,
        preflight_dir: PathBuf,
        payment_mfa_keys: TrustedKeyRing,
    ) -> Result<(), ProblemDetails> {
        let router = self.placement_router.clone().ok_or_else(unavailable)?;
        self.bank = Some(Arc::new(BankRuntime {
            preflight_dir,
            payment_mfa_keys,
            keys: self
                .bank
                .as_ref()
                .map_or_else(TrustedKeyRing::empty, |b| b.keys.clone()),
            invalid_webhook_signatures: AtomicU64::new(0),
            store: Arc::new(PgBankStore(router, self.admission_control.clone())),
            transport: Arc::new(proxy),
        }));
        Ok(())
    }
}

pub(crate) fn reconcile_replay(state: &Arc<ApiState>, ctx: &TenantCtx, key: &str) {
    let Some(bank) = state.bank.clone() else {
        return;
    };
    let (state, ctx, key) = (state.clone(), ctx.clone(), key.to_owned());
    tokio::spawn(async move {
        let now = jiff::Timestamp::now().as_millisecond();
        if state
            .verify_authority_boot_admission(&ctx, 0, None, now)
            .await
            .is_ok()
            && let Err(e) = aifina_store_sqlite::engines::bank::proxyma::reconcile_draft(
                bank.store.as_ref(),
                &bank.transport,
                &ctx,
                &key,
                now,
            )
            .await
        {
            tracing::warn!(org=%ctx.org_id,code=%e.code,"draft acknowledgement unresolved");
        }
    });
}

/// Start once on the first fully scoped admission. No proof is inherited by this task.
pub(crate) fn activate(state: &Arc<ApiState>, ctx: &TenantCtx) {
    if state.bank.is_none() || state.placement_router.is_none() || ctx.visible_direction_ids != "*"
    {
        return;
    }
    let key = (ctx.tenant_id.to_string(), ctx.org_id.to_string());
    if !state
        .bank_workers
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(key)
    {
        return;
    }
    let shutdown = state.bank_shutdown.clone();
    let weak = Arc::downgrade(state);
    let ctx = ctx.to_owned();
    tokio::spawn(async move {
        let clock = || jiff::Timestamp::now().as_millisecond();
        let mut cursor = None;
        let mut timer = tokio::time::interval(std::time::Duration::from_secs(5));
        timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                biased;
                () = shutdown.cancelled()=>break,
                _ = timer.tick()=>{}
            }
            let Some(state) = weak.upgrade() else { break };
            let Some(bank) = &state.bank else { break };
            if state
                .verify_authority_boot_admission(&ctx, 0, None, clock())
                .await
                .is_err()
            {
                continue;
            }
            let transport = WriterTransport(&state, bank.transport.as_ref());
            let tick = aifina_treasury::sync_worker::sweep(
                bank.store.as_ref(),
                &transport,
                &ctx,
                &mut cursor,
                clock,
            );
            tokio::select! {
                () = shutdown.cancelled()=>break,
                result = tick=>if let Err(e)=result {
                    tracing::warn!(org=%ctx.org_id,code=%e.code,"bank job remains unresolved");
                }
            }
        }
    });
}
