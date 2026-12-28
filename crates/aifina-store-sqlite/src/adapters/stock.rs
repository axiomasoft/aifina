//! Transactional warehouse command and balance handlers shared by both stores.
use super::{
    metadata::invalid,
    stock_reconciliation as reconcile, stock_reconciliation_rows as rows,
    stock_storage::{available, custody, item, method, new_id, opening, pool, warehouse},
    stock_traceability as trace, stock_traceability_rows as trace_rows,
};
use aifina_core::{
    AccountId, BusinessDate, Money, OrgId, PrefixedUlid, ProblemDetails, QtyMicro, StockId,
    TenantCtx, canonicalize_jcs_string,
};
use aifina_ledger::{
    domain::balance::{Resource, ScopeKind, aggregate},
    ports::DocumentRepository,
};
use aifina_ports::QueryPage;
use aifina_stock::{Balance, Position, Posting, Receipt, StockError, StockPostingPort};
use aifina_tax::{
    adapters::{dispatch::verify_org, storage::failure},
    ports::TaxStorePort,
};
use serde::Deserialize;
use serde_json::{Value, json};

/// Semantic view of the available physical quantity.
pub const BALANCE: &str = "inventory.balance";

/// Ability required by all three warehouse postings.
pub fn command_ability(key: &str) -> Option<&'static str> {
    use aifina_config_trade::stocktake;
    match key {
        "inventory.issue"
        | "inventory.receive"
        | "inventory.transfer"
        | trace::PREPARE
        | trace::RECEIPT => Some("inventory.movement.post"),
        "inventory.match_invoice" | "inventory.adjust_cost" => Some("ledger.entry.post"),
        stocktake::OPEN | stocktake::RECORD => Some(stocktake::RECORD),
        stocktake::APPROVE | stocktake::RETURN => Some(stocktake::APPROVE),
        _ => None,
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Command {
    basis_id: PrefixedUlid,
    item_variant_id: PrefixedUlid,
    account_id: AccountId,
    custody: String,
    method: String,
    #[serde(flatten)]
    movement: Input,
}

#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields, rename_all_fields = "camelCase")]
enum Input {
    Opening {
        opening_lot_id: PrefixedUlid,
    },
    Receive {
        warehouse_id: PrefixedUlid,
        qty_micro: QtyMicro,
        cost: Money,
        reserve: Option<Money>,
        acquisition_date: BusinessDate,
        trace_ref: Option<String>,
    },
    Transfer {
        warehouse_id: PrefixedUlid,
        qty_micro: QtyMicro,
        to_warehouse_id: PrefixedUlid,
        to_custody: Option<String>,
        to_account_id: Option<AccountId>,
    },
    Issue {
        warehouse_id: PrefixedUlid,
        qty_micro: QtyMicro,
    },
}

pub(super) fn problem(error: StockError) -> ProblemDetails {
    let code = match error {
        StockError::ValuationLocked => "aifina.inventory.valuation_locked_by_stock",
        StockError::Insufficient => "aifina.inventory.insufficient_stock",
        _ => "aifina.validation.invalid_payload",
    };
    ProblemDetails::from_code(code, error.to_string()).with_status(error.status())
}

/// Register deltas and receipt references for the caller's existing unit of work.
pub struct Posted {
    movement: PrefixedUlid,
    plan: aifina_stock::PostingPlan,
    deltas: Vec<(Resource, i64)>,
}

use aifina_ledger::{
    application::periods::cost_adjustment::{CostAdjustmentReceipt, PostCostAdjustmentCommand},
    domain::periods::vat_lineage_types::LotLineageGraph,
};
use aifina_migration::opening::OpeningStore;
/// Inputs already scoped to the current stock lock.
pub type Adjustment = (
    PostCostAdjustmentCommand,
    LotLineageGraph,
    std::collections::BTreeMap<String, Money>,
);
/// Ledger result for a signed adjustment, including the zero-delta case.
pub type Allocation = Result<Option<CostAdjustmentReceipt>, ProblemDetails>;
/// Additional ledger operation needed on a stock transaction.
#[expect(async_fn_in_trait, reason = "transaction-local period router")]
pub trait StockWriter: OpeningStore + StockPostingPort<Error = ProblemDetails> {
    /// Adjust available quantities on the current document repository.
    async fn adjust(&mut self, run: &Execution<'_>, posted: &Posted) -> Result<(), ProblemDetails>;
    /// Seal the document-linked custody pair on this same connection.
    async fn transfer_journal(
        &mut self,
        run: &Execution<'_>,
        group: aifina_ledger::domain::journal::PostingGroup,
    ) -> Result<(), ProblemDetails>;
    /// Seal the current graph using the writer's existing ledger repository.
    async fn allocate(&mut self, run: &Execution<'_>, work: Adjustment) -> Allocation;
}
/// Authenticated transaction context and ledger receipt binding.
pub struct Execution<'a> {
    /// Verified organization and identity.
    pub ctx: &'a TenantCtx,
    /// Receipt idempotency key.
    pub key: &'a str,
    /// Canonical request digest.
    pub hash: String,
    /// Transaction timestamp.
    pub now: i64,
}
/// Plan and apply one posting under the organization lock.
pub async fn post(
    tx: &mut impl StockWriter,
    run: &Execution<'_>,
    key: &str,
    raw: &str,
) -> Result<Posted, ProblemDetails> {
    let ctx = run.ctx;
    verify_org(tx, ctx).await?;
    let org = &ctx.org_id;
    if key == trace::RECEIPT {
        tx.lock(org.as_str(), "inventory.stock").await?;
        return trace::confirm_receipt(tx, run, raw).await;
    }
    let (body, evidence) = trace::split(raw)?;
    if command_ability(key) != Some("inventory.movement.post") {
        tx.lock(org.as_str(), "inventory.stock").await?;
        let raw = canonicalize_jcs_string(&body).map_err(invalid)?;
        let posted = reconcile::command(tx, run, key, &raw).await?;
        if key == aifina_config_trade::stocktake::APPROVE && !posted.plan.movements.is_empty() {
            let profile = trace_rows::profile(tx, org).await?;
            trace::apply(tx, run, key, &profile, &evidence, &posted.plan).await?;
        }
        return Ok(posted);
    }
    let cmd: Command = serde_json::from_value(body).map_err(invalid)?;
    let item = item(tx, org, &cmd.item_variant_id).await?;
    let locked = tx.lock_item(org, &item).await?;
    let profile = trace_rows::profile(tx, org).await?;
    let sku = profile.skus.get(&cmd.item_variant_id);
    let holding = custody(&cmd.custody)?;
    let position = |warehouse| Position {
        org: org.clone(),
        item: item.clone(),
        variant: cmd.item_variant_id.clone(),
        warehouse,
        custody: holding,
    };
    let valuation = method(&cmd.method)?;
    let posting = Posting {
        id: new_id("mov")?,
        basis: cmd.basis_id,
    };
    let movement = posting.id.clone();
    let policy = rows::settings(tx, org).await?;
    let mut effects = reconcile::Effects::default();
    let plan = match (key, cmd.movement) {
        ("inventory.receive", Input::Opening { opening_lot_id }) => {
            let (warehouse, receipt) = opening(tx, ctx, &item, opening_lot_id, posting).await?;
            let source = pool(tx, position(warehouse), cmd.account_id).await?;
            effects
                .receive(tx, &locked, &source, valuation, receipt)
                .await
        }
        (
            "inventory.receive",
            Input::Receive {
                warehouse_id,
                qty_micro,
                cost,
                reserve,
                acquisition_date,
                trace_ref,
            },
        ) => {
            let source = pool(tx, position(warehouse_id), cmd.account_id).await?;
            let receipt = Receipt {
                lot: StockId::generate(),
                posting,
                date: acquisition_date,
                trace: evidence
                    .batch
                    .as_ref()
                    .map(|b| b.rnpt.clone())
                    .or(trace_ref),
                opening_lot: None,
                balance: Balance {
                    qty: qty_micro,
                    cost,
                    reserve: reserve.unwrap_or(Money::zero(source.currency)),
                },
            };
            effects
                .receive(tx, &locked, &source, valuation, receipt)
                .await
        }
        (
            "inventory.issue" | trace::PREPARE,
            Input::Issue {
                warehouse_id,
                qty_micro,
            },
        ) => {
            let source = pool(tx, position(warehouse_id), cmd.account_id).await?;
            let untracked = sku.is_none() && key != trace::PREPARE;
            let result = if untracked && policy.inventory.short_unit_cost.is_some() {
                let doc = rows::ground(tx, org, &posting.basis).await?;
                let (plan, short) = locked
                    .issue_with_shortage(&source, valuation, qty_micro, &posting, doc.date, |q| {
                        policy.inventory.estimate(q)
                    })
                    .map_err(problem)?;
                effects.short = short;
                Ok(plan)
            } else {
                locked
                    .issue(&source, valuation, qty_micro, &posting)
                    .map_err(problem)
            };
            effects.pool = Some(source);
            result
        }
        (
            "inventory.transfer",
            Input::Transfer {
                warehouse_id,
                qty_micro,
                to_warehouse_id,
                to_custody,
                to_account_id,
            },
        ) => {
            let source = pool(tx, position(warehouse_id), cmd.account_id).await?;
            let mut destination = position(to_warehouse_id);
            if let Some(key) = to_custody {
                destination.custody = custody(&key)?;
            }
            let account = if sku.is_some_and(|s| s.marked) {
                destination.custody = aifina_stock::Custody::InTransitAgent;
                trace_rows::agent_account(tx, &source, &profile).await?
            } else {
                to_account_id.unwrap_or_else(|| source.account.clone())
            };
            let destination = pool(tx, destination, account).await?;
            locked
                .transfer(
                    (&source, &destination),
                    valuation,
                    qty_micro,
                    &posting,
                    new_id("mov")?,
                    StockId::generate,
                )
                .map_err(problem)
        }
        _ => return Err(invalid("movement fields do not match command")),
    }?;
    if key != trace::PREPARE {
        tx.apply(&plan).await?;
    }
    let task = trace::apply(tx, run, key, &profile, &evidence, &plan).await?;
    if key == trace::PREPARE {
        return Posted::receipt(task.ok_or_else(|| invalid("seller task required"))?);
    }
    let excluded = effects
        .persist(tx, run, &plan, &policy.inventory, key)
        .await?;
    physical(movement, plan, excluded)
}

impl Posted {
    pub(super) fn receipt(id: PrefixedUlid) -> Result<Self, ProblemDetails> {
        physical(id, aifina_stock::PostingPlan::default(), 0)
    }
}
pub(super) fn physical(
    movement: PrefixedUlid,
    plan: aifina_stock::PostingPlan,
    excluded: i64,
) -> Result<Posted, ProblemDetails> {
    let mut deltas = aggregate(plan.movements.iter().map(|m| {
        (
            Resource {
                scope_kind: ScopeKind::StockSku,
                warehouse_id: m.position.warehouse.clone(),
                item_variant_id: m.position.variant.clone(),
            },
            m.qty,
        )
    }))?;
    if let Some((_, qty)) = deltas.first_mut() {
        *qty = qty
            .checked_add(excluded)
            .ok_or_else(|| invalid("availability overflow"))?;
    }
    Ok(Posted {
        movement,
        plan,
        deltas,
    })
}

impl Posted {
    /// Apply one ordered ledger adjustment per net ATP resource.
    pub async fn adjust(
        &self,
        repo: &mut impl DocumentRepository,
        key: &str,
    ) -> Result<(), ProblemDetails> {
        for (resource, delta) in &self.deltas {
            if *delta != 0 {
                repo.adjust(resource, *delta, key).await?;
            }
        }
        Ok(())
    }

    /// Enqueue physical changes with post-adjustment ATP and return the canonical warehouse receipt.
    pub async fn finish(
        self,
        tx: &mut impl TaxStorePort,
        org: &OrgId,
        now: i64,
    ) -> Result<String, ProblemDetails> {
        if self.plan.movements.is_empty() {
            return canonicalize_jcs_string(&json!({"aggregateId":self.movement})).map_err(failure);
        }
        let movements: Vec<_> = self.plan.movements.iter().map(|m| &m.id).collect();
        let lots: Vec<_> = self.plan.created.iter().map(|l| &l.id).collect();
        let mut changes = Vec::new();
        for (resource, delta) in self.deltas {
            let qty = available(tx, org, &resource.warehouse_id, &resource.item_variant_id).await?;
            changes.push(json!({"warehouseId":resource.warehouse_id,"itemVariantId":resource.item_variant_id,"deltaQtyMicro":QtyMicro(delta),"availableQtyMicro":qty}));
        }
        let event = canonicalize_jcs_string(&json!({"movementIds":movements,"changes":changes}))
            .map_err(failure)?;
        tx.execute("INSERT INTO sys_outbox(event_id,org_id,topic,payload_jcs,status,occurred_at_ms,created_at_ms)
            VALUES($1,$2,'StockAtpChangedEvent',$3,'PENDING',$4,$4)",vec![new_id("evt")?.as_str().into(),org.as_str().into(),event.into(),now.into()]).await?;
        canonicalize_jcs_string(
            &json!({"aggregateId":self.movement,"movementIds":movements,"lotIds":lots}),
        )
        .map_err(failure)
    }
}

/// Read the warehouse view in the caller's tenant snapshot.
pub(super) async fn query(
    tx: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    filters: &Value,
) -> Result<QueryPage, ProblemDetails> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct Filter {
        warehouse_id: PrefixedUlid,
        item_variant_id: PrefixedUlid,
    }
    verify_org(tx, ctx).await?;
    let filter: Filter = serde_json::from_value(filters.clone()).map_err(invalid)?;
    let org = &ctx.org_id;
    warehouse(tx, org, &filter.warehouse_id).await?;
    item(tx, org, &filter.item_variant_id).await?;
    let qty = available(tx, org, &filter.warehouse_id, &filter.item_variant_id).await?;
    Ok(QueryPage {
        data: json!({"warehouseId":filter.warehouse_id,"itemVariantId":filter.item_variant_id,"availableQtyMicro":qty}),
        next_cursor: None,
    })
}
