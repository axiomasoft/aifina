use super::*;
use aifina_core::CommandReceiptId;
use aifina_ports::{
    BoxFuture, CommandBus, CommandEnvelope, CommandReceipt, QueryPage, QueryRequest, SemanticQuery,
};
use aifina_reghub::{delivery::LiveModules, persistence};
use aifina_store_pg::{PlacementRouter, TenantPrologueCtx, begin_read_tx, begin_write_tx};
use aifina_store_sqlite::standalone_db_opener::SqliteLifecycleHost;
use ed25519_dalek::VerifyingKey;
use serde_json::{Value, json};

enum Backend {
    Pg(Arc<PlacementRouter>),
    Local(Arc<SqliteLifecycleHost>),
}
// Only executable slots are cached. Grants and verification always hit the database.
// Keep weak handles to superseded snapshots until in-flight hooks have drained.
#[derive(Default)]
struct Slots {
    active: std::collections::HashMap<(String, String), Arc<LiveModules>>,
    retired: Vec<std::sync::Weak<LiveModules>>,
}
fn tenant(c: &TenantCtx) -> (String, String) {
    (c.tenant_id.to_string(), c.org_id.to_string())
}
struct Host {
    slots: tokio::sync::RwLock<Slots>,
    db: Backend,
    key: Option<VerifyingKey>,
}
type Res<T> = Result<T, ProblemDetails>;
pub(super) fn unavailable() -> ProblemDetails {
    ProblemDetails::from_code("aifina.reghub.unavailable", "RegHub storage unavailable")
        .with_status(503)
}
impl Host {
    async fn run(&self, c: &TenantCtx, name: &str, p: &Value, write: bool) -> Res<Value> {
        match &self.db {
            Backend::Local(host) => {
                let mut tx = host
                    .begin_immediate_write()
                    .await
                    .map_err(|_| unavailable())?;
                let data = if write {
                    persistence::write(&mut tx, c, name, p, self.key.as_ref(), true).await?
                } else {
                    persistence::read(&mut tx, c, name, p).await?
                };
                tx.commit().map_err(|_| unavailable())?;
                Ok(data)
            }
            Backend::Pg(router) => {
                let route = router
                    .resolve(c.org_id.as_str())
                    .await
                    .map_err(|e| e.to_problem_details())?;
                let pro =
                    TenantPrologueCtx::from_verified_tenant_ctx(c, route.placement_epoch, false)
                        .map_err(|e| e.to_problem_details())?;
                let mut tx = if write {
                    begin_write_tx(&route.rw_pool, &pro).await
                } else {
                    begin_read_tx(&route.rw_pool, &pro).await
                }
                .map_err(|e| e.to_problem_details())?;
                let data = if write {
                    persistence::write(&mut tx, c, name, p, self.key.as_ref(), false).await?
                } else {
                    persistence::read(&mut tx, c, name, p).await?
                };
                tx.commit().await.map_err(|e| e.to_problem_details())?;
                Ok(data)
            }
        }
    }
}
impl CommandBus for Host {
    fn dispatch<'a>(
        &'a self,
        c: &'a TenantCtx,
        cmd: CommandEnvelope,
    ) -> BoxFuture<'a, Res<CommandReceipt>> {
        Box::pin(async move {
            let data = self.run(c, &cmd.command_key, &cmd.payload, true).await?;
            let cmd_receipt_id = data["receipt"]
                .as_str()
                .map(CommandReceiptId::parse)
                .transpose()
                .map_err(|_| unavailable())?
                .unwrap_or_else(|| c.correlation_id.clone());
            Ok(CommandReceipt {
                cmd_receipt_id,
                status_code: 200,
                idempotency_replayed: data["replayed"] == true,
                data,
            })
        })
    }
}
impl SemanticQuery for Host {
    fn execute<'a>(&'a self, c: &'a TenantCtx, q: QueryRequest) -> BoxFuture<'a, Res<QueryPage>> {
        Box::pin(async move {
            Ok(QueryPage {
                data: self.run(c, &q.view_key, &q.filters, false).await?,
                next_cursor: None,
            })
        })
    }
}

/// Tenant-bound RegHub operations over the host's data plane.
pub struct CapabilityTokenStore(Host);
impl CapabilityTokenStore {
    /// Use the same routed PG19 databases as the rest of the API.
    pub fn postgres(router: Arc<PlacementRouter>) -> Self {
        Self(Host {
            db: Backend::Pg(router),
            key: None,
            slots: Default::default(),
        })
    }
    /// Attach an unlocked, migrated SQLite3MC host.
    pub fn sqlite(host: Arc<SqliteLifecycleHost>) -> Self {
        Self(Host {
            db: Backend::Local(host),
            key: None,
            slots: Default::default(),
        })
    }
    /// Pin the trusted PubHub moderation key at host bootstrap.
    #[must_use]
    pub fn with_pubhub(mut self, key: VerifyingKey) -> Self {
        self.0.key = Some(key);
        self
    }
    pub(super) async fn write(
        &self,
        c: &TenantCtx,
        name: &str,
        payload: Value,
    ) -> Res<CommandReceipt> {
        self.0
            .dispatch(
                c,
                CommandEnvelope {
                    command_key: name.into(),
                    idempotency_key: c.correlation_id.to_string(),
                    payload,
                },
            )
            .await
    }
    pub(crate) async fn read(&self, c: &TenantCtx, name: &str, filters: Value) -> Res<Value> {
        Ok(self
            .0
            .execute(
                c,
                QueryRequest {
                    view_key: name.into(),
                    filters,
                    cursor: None,
                    limit: 1,
                },
            )
            .await?
            .data)
    }
    /// Persist the administrator's allowed scopes, including explicit withdrawal.
    pub async fn register_granted_scopes(
        &self,
        c: &TenantCtx,
        module: &str,
        scopes: &[String],
    ) -> Res<()> {
        self.write(c, "grant", json!({"module":module,"scopes":scopes,"now":0}))
            .await?;
        Ok(())
    }
    /// Number of SHA-256 token digests in this organization.
    pub async fn stored_digest_count(&self, c: &TenantCtx) -> Res<u64> {
        self.read(c, "count", Value::Null)
            .await?
            .as_u64()
            .ok_or_else(unavailable)
    }
    /// Install a signed delivery. A replay returns the original installation receipt.
    pub async fn install(
        &self,
        c: &TenantCtx,
        notice: &str,
        afpkg: &str,
        now_ms: i64,
    ) -> Res<CommandReceipt> {
        let receipt = self
            .write(
                c,
                "install",
                json!({"notice":notice,"afpkg":afpkg,"now":now_ms}),
            )
            .await?;
        if !receipt.idempotency_replayed {
            let mut slots = self.0.slots.write().await;
            if let Some(old) = slots.active.remove(&tenant(c)) {
                slots.retired.push(Arc::downgrade(&old));
            }
        }
        self.live_modules(c).await?;
        Ok(receipt)
    }
    /// One-click host entrypoint. A transport failure leaves the committed
    /// installation intact and its original event pending for the sender.
    pub async fn install_and_notify(
        &self,
        c: &TenantCtx,
        notice: &str,
        afpkg: &str,
        now_ms: i64,
        client: &reqwest::Client,
        endpoint: &str,
    ) -> Res<(CommandReceipt, Res<bool>)> {
        let receipt = self.install(c, notice, afpkg, now_ms).await?;
        let sent = self
            .deliver(c, client, endpoint, receipt.cmd_receipt_id.as_str())
            .await;
        Ok((receipt, sent))
    }
    /// Restore active UI and hook slots after installation or process restart.
    pub async fn live_modules(&self, c: &TenantCtx) -> Res<Arc<LiveModules>> {
        let id = tenant(c);
        if let Some(live) = self.0.slots.read().await.active.get(&id) {
            return Ok(live.clone());
        }
        let mut slots = self.0.slots.write().await;
        if let Some(live) = slots.active.get(&id) {
            return Ok(live.clone());
        }
        let rows = self.read(c, "active", Value::Null).await?;
        let live = Arc::new(LiveModules::restore(
            rows.as_array().ok_or_else(unavailable)?,
        )?);
        slots.active.insert(id, live.clone());
        Ok(live)
    }
    pub(crate) fn loaded(&self, c: &TenantCtx) -> Option<Arc<LiveModules>> {
        self.0
            .slots
            .try_read()
            .ok()?
            .active
            .get(&tenant(c))
            .cloned()
    }
    /// Apply a signed revocation and stop all loaded copies of the fenced module.
    pub async fn revoke(&self, c: &TenantCtx, notice: &str, now_ms: i64) -> Res<i64> {
        let r = self
            .write(c, "revoke", json!({"notice":notice,"now":now_ms}))
            .await?;
        let generation = r.data["generation"].as_i64().ok_or_else(unavailable)?;
        let module = r.data["moduleId"].as_str().ok_or_else(unavailable)?;
        let mut slots = self.0.slots.write().await;
        for live in slots
            .active
            .values()
            .cloned()
            .chain(slots.retired.iter().filter_map(std::sync::Weak::upgrade))
        {
            if live.coordinator.module_epochs_map().contains_key(module) {
                live.stop(module, generation);
            }
        }
        slots.retired.retain(|w| w.strong_count() > 0);
        Ok(generation)
    }
    /// Deliver one pending event. Never hold a transaction over the network.
    /// The stable event id deduplicates a retry after a lost response.
    pub async fn send_receipt(
        &self,
        c: &TenantCtx,
        client: &reqwest::Client,
        endpoint: &str,
    ) -> Res<bool> {
        self.deliver(c, client, endpoint, "").await
    }
    async fn deliver(
        &self,
        c: &TenantCtx,
        client: &reqwest::Client,
        endpoint: &str,
        filter: &str,
    ) -> Res<bool> {
        let url = reqwest::Url::parse(endpoint).map_err(|_| unavailable())?;
        let delivery = url
            .path()
            .strip_prefix("/v1/deliveries/")
            .and_then(|path| path.strip_suffix("/install-receipt"));
        if let Some(id) = delivery {
            aifina_core::PrefixedUlid::parse_with_prefix("dlv", id).map_err(|_| unavailable())?;
        }
        let event = self
            .read(c, "pending", json!({"event":filter,"delivery":delivery}))
            .await?;
        if event.is_null() {
            return Ok(false);
        }
        let id = event["event"].as_str().ok_or_else(unavailable)?;
        let payload = event["payload"].as_str().ok_or_else(unavailable)?;
        // PubHub binds a delivery to the immutable outbox bytes. Generic
        // event subscribers still receive the complete receipt.
        let receipt: Value = serde_json::from_str(payload).map_err(|_| unavailable())?;
        if receipt["eventId"] != id || receipt["deliveryId"].as_str() != delivery {
            return Err(unavailable());
        }
        let body = if delivery.is_some() {
            aifina_core::canonicalize_jcs_bytes(&json!({
                "receipt_digest": hex::encode(Sha256::digest(payload.as_bytes()))
            }))
            .map_err(|_| unavailable())?
        } else {
            payload.as_bytes().to_vec()
        };
        let response = client
            .post(endpoint)
            .header("Idempotency-Key", id)
            .header("Content-Type", "application/json")
            .body(body)
            .send()
            .await
            .map_err(|_| unavailable())?;
        let response_status = response.status();
        if !response_status.is_success() {
            return Err(unavailable());
        }
        let reply = response.bytes().await.map_err(|_| unavailable())?;
        if let Some(id) = delivery {
            if response_status != 200 {
                return Err(unavailable());
            }
            aifina_core::scan_json_strict(&reply).map_err(|_| unavailable())?;
            let ack: Value = serde_json::from_slice(&reply).map_err(|_| unavailable())?;
            if ack["delivery_id"] != id
                || ack["installed"] != true
                || !ack["idempotent_replay"].is_boolean()
            {
                return Err(unavailable());
            }
        }
        self.write(c, "ack", json!({"event":id,"now":0})).await?;
        Ok(true)
    }
    /// Resolve archived labels and module links through the normal HTTP serializer.
    pub async fn module_response(&self, c: &TenantCtx, module: &str) -> Response<Body> {
        match self.read(c, "module", json!({"module":module})).await {
            Ok(data) => jcs_json_response(StatusCode::OK, &data, &[]),
            Err(p) => jcs_problem_response(&p),
        }
    }
}
