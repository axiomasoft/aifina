//! Maintenance and exact-cursor reconciliation for one admitted subscription.
use super::*;
use aifina_store_sqlite::adapters::finbridge::service::{RECOGNIZE, REPLAY, SignedCheckpoint};
use serde_json::json;

impl Subscription {
    /// Recheck route, credentials, required durable coverage and dated chart at each boot.
    pub async fn prepare(&self, state: &ApiState) -> Result<(), ProblemDetails> {
        if let Err(problem) = self.check_binding(state) {
            self.service.revoke();
            self.check_owner(state)?;
            self.service
                .register_required(state.command_bus.as_ref(), &self.ctx)
                .await?;
            return Err(problem);
        }
        self.service
            .prepare(
                state.command_bus.as_ref(),
                state.semantic_query.as_ref(),
                &self.ctx,
            )
            .await
    }

    /// Reconcile each configured currency at the cursor and effects version read before GET.
    pub async fn reconcile(&self, state: &ApiState) -> Result<(), ProblemDetails> {
        let _guard = self.serial.lock().await;
        self.authorize(state)?;
        let route = self.service.checkpoint_route.as_ref().ok_or_else(denied)?;
        for &currency in &route.currencies {
            let data = self
                .service
                .inspect(state.semantic_query.as_ref(), &self.ctx, json!({}))
                .await?
                .data;
            let position = |name: &str| {
                data[name]
                    .as_str()
                    .ok_or_else(|| invalid("missing configured stream"))?
                    .parse::<i64>()
                    .map_err(invalid)
            };
            let cursor = position("processed")?;
            let version = position("effectVersion")?;
            let target = SignedCheckpoint::target(cursor, currency);
            let mut wire = self
                .service
                .source
                .envelope("billium.accounting.request.v1");
            wire.insert("method", "GET");
            wire.insert("target", &target);
            let (body, signature, request_signature) = self
                .exchange(state, EgressHttpMethod::Get, &target, wire)
                .await?;
            self.authorize(state)?;
            self.service
                .record_checkpoint(
                    state.command_bus.as_ref(),
                    &self.ctx,
                    SignedCheckpoint {
                        cursor,
                        version,
                        currency,
                        body,
                        signature,
                        request_signature,
                        origin: self.transport.origin.clone(),
                        pin: self.transport.pin.clone(),
                    },
                )
                .await?;
        }
        Ok(())
    }

    async fn maintenance(&self, state: &ApiState) -> Result<(), ProblemDetails> {
        let _guard = self.serial.lock().await;
        self.authorize(state)?;
        let now = crate::middleware::current_epoch_secs(state)
            .checked_mul(1000)
            .ok_or_else(|| invalid("clock out of range"))?;
        let date = aifina_core::BusinessDate::from_utc_ms(now).map_err(invalid)?;
        let debt = self
            .service
            .inspect(
                state.semantic_query.as_ref(),
                &self.ctx,
                json!({"dueOn":date}),
            )
            .await?
            .data;
        for (field, key) in [("openings", REPLAY), ("due", RECOGNIZE)] {
            for row in debt[field].as_array().into_iter().flatten() {
                self.authorize(state)?;
                let mut ctx = self.ctx.clone();
                ctx.correlation_id = CommandReceiptId::generate();
                let payload = if key == REPLAY {
                    json!({"opening":row["id"],"attempt":ctx.correlation_id})
                } else {
                    json!({"invoice":row["source_fact_ref"],"date":row["recognition_date"],"attempt":ctx.correlation_id})
                };
                self.service
                    .dispatch(state.command_bus.as_ref(), &ctx, key, payload)
                    .await?;
            }
        }
        Ok(())
    }

    /// Hosted workers run after boot admission and share its ordered shutdown token.
    pub async fn serve(&self, state: &ApiState, stop: CancellationToken) {
        let mut daily = tokio::time::interval(Duration::from_secs(86400));
        daily.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut poll = tokio::time::interval(Duration::from_secs(60));
        poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            let checkpoint = tokio::select! {biased; ()=stop.cancelled()=>break,
            _=daily.tick()=>true,_=poll.tick()=>false,()=self.wake.notified()=>false};
            let work = async {
                if checkpoint {
                    self.reconcile(state).await
                } else {
                    let pull = self.tick(state).await;
                    self.maintenance(state).await?;
                    pull
                }
            };
            tokio::select! { biased; ()=stop.cancelled()=>break,
                result=work=>if let Err(error)=result { tracing::warn!(code=%error.code, "FinBridge subscription work failed"); }
            }
        }
        self.service.revoke();
    }
}

/// Prepare registered subscriptions after authority boot and join them on shutdown.
pub async fn start_finbridge(
    state: Arc<ApiState>,
    stop: CancellationToken,
) -> tokio::task::JoinHandle<()> {
    let mut workers = tokio::task::JoinSet::new();
    for subscription in &state.finbridge {
        if let Err(problem) = subscription.prepare(&state).await {
            tracing::warn!(code=%problem.code, "FinBridge subscription admission refused");
            continue;
        }
        let (worker, host, token) = (subscription.clone(), state.clone(), stop.clone());
        workers.spawn(async move { worker.serve(&host, token).await });
    }
    tokio::spawn(async move {
        stop.cancelled().await;
        while let Some(joined) = workers.join_next().await {
            if let Err(error) = joined {
                tracing::error!(%error,"FinBridge worker exited abnormally");
            }
        }
    })
}
