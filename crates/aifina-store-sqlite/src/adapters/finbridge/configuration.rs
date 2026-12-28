use super::{
    service::{self, Service},
    *,
};
use aifina_core::{BusinessDate, canonicalize_jcs_string};
use aifina_ports::{CommandBus, CommandEnvelope, SemanticQuery};
use serde_json::{Value, json};
use std::sync::{Arc, atomic::Ordering};

/// Local admission generation and bound owner lease. A fresh or revoked subscription is disabled.
#[derive(Default)]
pub struct Admission {
    gate: std::sync::atomic::AtomicU64,
    owner: std::sync::RwLock<Option<(String, u64)>>,
}
impl Admission {
    /// Construct a disabled admission pre-bound to a logical owner and handover generation.
    pub fn with_owner(owner: impl Into<String>, generation: u64) -> Self {
        Self {
            gate: 0.into(),
            owner: std::sync::RwLock::new(Some((owner.into(), generation))),
        }
    }
    /// Bind or update the logical owner and handover generation for this process.
    pub fn bind_owner(&self, owner: impl Into<String>, generation: u64) {
        if let Ok(mut guard) = self.owner.write() {
            *guard = Some((owner.into(), generation));
        }
    }
    /// Clear any in-memory owner binding (e.g. on revoke or reset).
    pub fn clear_owner(&self) {
        if let Ok(mut guard) = self.owner.write() {
            *guard = None;
        }
    }
    /// Return the currently claimed `(owner, generation)` bound to this process, if any.
    pub fn claimed_owner(&self) -> Option<(String, u64)> {
        self.owner.read().ok().and_then(|guard| guard.clone())
    }
    pub(super) fn active(&self) -> bool {
        self.gate.load(Ordering::Acquire) & 1 == 1
    }
    fn invalidate(&self) -> u64 {
        let next = |n: u64| (n | 1).saturating_add(1).min(u64::MAX - 1);
        let old = self
            .gate
            .try_update(Ordering::AcqRel, Ordering::Acquire, |n| Some(next(n)))
            .unwrap_or_default();
        next(old)
    }
    /// Seed the prior admitted state in the historical-delivery test fixtures.
    #[cfg(feature = "finbridge-test-fixtures")]
    pub fn historical_fixture() -> Self {
        Self {
            gate: 1.into(),
            owner: std::sync::RwLock::new(None),
        }
    }
}
impl Service {
    /// Stop new work immediately. Reads of historical debt remain available.
    pub fn revoke(&self) {
        self.admission.invalidate();
    }

    /// Declare the owner's required currencies independently of data-plane availability.
    pub async fn register_required(
        self: &Arc<Self>,
        bus: &dyn CommandBus,
        ctx: &TenantCtx,
    ) -> Result<()> {
        let mut ctx = ctx.clone();
        ctx.correlation_id = aifina_core::CommandReceiptId::generate();
        self.send(
            bus,
            &ctx,
            service::CONFIGURE,
            json!({"attempt":ctx.correlation_id}),
        )
        .await?;
        Ok(())
    }

    /// Install required coverage and validate the complete dated management chart before intake.
    pub async fn prepare(
        self: &Arc<Self>,
        bus: &dyn CommandBus,
        query: &dyn SemanticQuery,
        ctx: &TenantCtx,
    ) -> Result<()> {
        let generation = self.admission.invalidate();
        self.register_required(bus, ctx).await?;
        let route = self.checkpoint_route.as_ref().ok_or_else(service::denied)?;
        let origin = reqwest::Url::parse(&route.origin).map_err(invalid)?;
        if origin.scheme() != "https"
            || origin.origin().ascii_serialization() != route.origin
            || route.pin.len() != 64
            || !route.pin.bytes().all(|b| b.is_ascii_hexdigit())
            || route.kid.is_empty()
            || route.currencies.is_empty()
            || self.vat_rules.is_empty()
            || self.source.source.keys.is_empty()
            || ctx.visible_direction_ids != "*"
            || !ctx.read_sensitive
        {
            return Err(service::denied());
        }
        let mut ctx = ctx.clone();
        let check = || self.inspect(query, &ctx, json!({"chartOn":route.earliest_date}));
        let chart = check().await?.data;
        if chart["ready"] != true {
            if chart["stockVersion"] != "2"
                || !chart["missing"].as_array().is_some_and(|codes| {
                    codes
                        .iter()
                        .all(|c| matches!(c.as_str(), Some("M.CASH_IN_TRANSIT" | "M.DEFERRED_REV")))
                })
            {
                return Err(invalid("incomplete management chart"));
            }
            let command = CommandEnvelope {
                command_key: "coa.profile.bootstrap".into(),
                idempotency_key: aifina_core::jcs_sha256_hex(&(
                    "finbridge.stock.v3",
                    &ctx.org_id,
                    route.earliest_date,
                ))
                .map_err(invalid)?,
                payload: json!({"profileJcs":aifina_ledger::domain::coa::MGMT_BASELINE_PROFILE_JCS,
                    "currency":chart["currency"],"effectiveOn":route.earliest_date,"requireStockV2":true}),
            };
            bus.dispatch(
                &TenantCtx {
                    correlation_id: aifina_core::CommandReceiptId::generate(),
                    ..ctx.clone()
                },
                command,
            )
            .await?;
            if check().await?.data["ready"] != true {
                return Err(invalid("management chart remains incomplete"));
            }
        }
        ctx.correlation_id = aifina_core::CommandReceiptId::generate();
        self.send(
            bus,
            &ctx,
            service::CONFIGURE,
            json!({"validate":true,"attempt":ctx.correlation_id}),
        )
        .await?;
        if generation == u64::MAX - 1
            || self
                .admission
                .gate
                .compare_exchange(
                    generation,
                    generation + 1,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                )
                .is_err()
        {
            return Err(service::denied());
        }
        Ok(())
    }
}

impl<D: TaxStorePort> FinBridgeStore<D> {
    pub(super) async fn chart(&mut self, date: BusinessDate) -> Result<Value> {
        let codes = self
            .rows(
                include_str!("../../../sql/finbridge/chart_accounts.sql"),
                [date.to_string().into()],
            )
            .await?;
        let roles = self
            .rows(
                include_str!("../../../sql/finbridge/management_accounts.sql"),
                [],
            )
            .await?;
        let required = [
            "51", "57.03", "62.01", "62.02", "63.01", "68.02", "76.АВ", "76.02", "76.09", "007",
            "76.19", "000.OB", "90.01.1", "90.03", "91.01", "91.02", "98.01",
        ];
        let missing: Vec<_> = required
            .iter()
            .filter_map(|&statutory| {
                let code = roles
                    .iter()
                    .find(|r| r["statutory"] == statutory)
                    .map_or(statutory, |r| r["management"].as_str());
                (!codes.iter().any(|r| r["code"] == code)).then_some(code)
            })
            .collect();
        let rows=self.rows("SELECT o.functional_currency, CAST(p.profile_version AS TEXT) AS version FROM core_organization o LEFT JOIN fin_coa_profile p ON p.org_id=o.id AND p.profile_id='mgmt_baseline' AND p.book_scope='MGMT' WHERE o.id=$2 AND (o.tenant_account_id=$1 OR (o.tenant_account_id IS NULL AND substr(o.id,5)=substr($1,5)))",[]).await?;
        let row = rows.first().ok_or_else(|| invalid("missing chart owner"))?;
        Ok(
            json!({"ready":missing.is_empty(),"missing":missing,"stockVersion":row.get("version"),"currency":row["functional_currency"]}),
        )
    }
    pub(super) async fn setting(
        &mut self,
        stream: &str,
        prefix: &str,
        value: String,
        now: i64,
    ) -> Result<u64> {
        let args = self.args([
            id()?.into(),
            now.into(),
            format!("finbridge.{prefix}.{stream}").into(),
            value.into(),
        ]);
        self.db
            .execute(
                include_str!("../../../sql/finbridge/close_setting.sql"),
                args,
            )
            .await
    }
    async fn setting_value(&mut self, stream: &str, prefix: &str) -> Result<Option<String>> {
        let key = format!("finbridge.{prefix}.{stream}");
        Ok(self.rows("SELECT k.value FROM org_setting k JOIN finbridge_stream s ON s.org_id=k.org_id WHERE s.tenant_id=$1 AND s.org_id=$2 AND s.id=$3 AND k.key=$4", [stream.into(), key.into()]).await?.pop().and_then(|mut row| row.remove("value")))
    }

    pub(super) async fn tail(&mut self, stream: &str) -> Result<i64> {
        self.setting_value(stream, "tail")
            .await?
            .map_or(Ok(0), |value| value.parse().map_err(invalid))
    }
}
impl<D: JournalTx> FinBridgeStore<D> {
    pub(super) async fn configure(
        &mut self,
        source: &Service,
        ctx: &TenantCtx,
        raw: &str,
        now: i64,
    ) -> Result<String> {
        let route = source
            .checkpoint_route
            .as_ref()
            .ok_or_else(service::denied)?;
        let stream = self.lock_stream(source).await?;
        self.verify_active_owner(Some(&stream), source).await?;
        let mut currencies = route.currencies.clone();
        if let Some(value) = self.setting_value(&stream, "currencies").await? {
            currencies.extend(
                serde_json::from_str::<Vec<aifina_core::CurrencyCode>>(&value).map_err(invalid)?,
            );
        }
        if serde_json::from_str::<Value>(raw).map_err(invalid)?["validate"] == true {
            if currencies.is_empty() || currencies != route.currencies {
                return Err(invalid("subscription omits required currencies"));
            }
            if self.chart(route.earliest_date).await?["ready"] != true {
                return Err(invalid("dated management chart unavailable"));
            }
            for class in source.vat_rules.keys() {
                self.dated_vat_rule(source, class, route.earliest_date, now)
                    .await?;
            }
            let p = self
                .progress(&stream)
                .await?
                .ok_or_else(|| invalid("missing stream"))?;
            self.recover_tail(&stream, source, ctx, now).await?;
            self.check_history(source, &stream, &p).await?;
        }
        if self
            .setting(
                &stream,
                "currencies",
                canonicalize_jcs_string(&currencies).map_err(invalid)?,
                now,
            )
            .await?
            != 1
        {
            return Err(invalid("missing or changed required currency coverage"));
        }
        service::outcome(&stream, "CONFIGURED")
    }
    pub(super) async fn wakeup(&mut self, source: &Service, raw: &str, now: i64) -> Result<String> {
        let wire: Value = serde_json::from_str(raw).map_err(invalid)?;
        if !source.source.matches_scope(&wire) {
            return Err(service::denied());
        }
        let tail = wire["cursorSeq"]
            .as_str()
            .and_then(|s| s.parse::<i64>().ok())
            .filter(|n| *n >= 0)
            .ok_or_else(|| invalid("invalid wakeup position"))?;
        let stream = self.lock_stream(source).await?;
        self.verify_active_owner(Some(&stream), source).await?;
        self.setting(&stream, "tail", tail.to_string(), now).await?;
        canonicalize_jcs_string(&json!({"aggregateId":self.scope.org_id,"status":"QUEUED"}))
            .map_err(invalid)
    }
}
