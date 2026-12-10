//! Transactional warehouse command and balance handlers shared by both stores.
use super::{
    metadata::invalid,
    stock_storage::{available, custody, item, method, new_id, opening, pool, warehouse},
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
    matches!(
        key,
        "inventory.receive" | "inventory.issue" | "inventory.transfer"
    )
    .then_some("inventory.movement.post")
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

fn problem(error: StockError) -> ProblemDetails {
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
    movements: Vec<PrefixedUlid>,
    lots: Vec<StockId>,
    deltas: Vec<(Resource, i64)>,
}

/// Plan and apply one posting under the organization lock.
pub async fn post(
    tx: &mut (impl TaxStorePort + StockPostingPort<Error = ProblemDetails>),
    ctx: &TenantCtx,
    key: &str,
    raw: &str,
) -> Result<Posted, ProblemDetails> {
    verify_org(tx, ctx).await?;
    let cmd: Command = serde_json::from_str(raw).map_err(invalid)?;
    let org = &ctx.org_id;
    let item = item(tx, org, &cmd.item_variant_id).await?;
    let locked = tx.lock_item(org, &item).await?;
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
    let plan = match (key, cmd.movement) {
        ("inventory.receive", Input::Opening { opening_lot_id }) => {
            let (warehouse, receipt) = opening(tx, ctx, &item, opening_lot_id, posting).await?;
            let source = pool(tx, position(warehouse), cmd.account_id).await?;
            locked.receive(&source, valuation, receipt)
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
                trace: trace_ref,
                opening_lot: None,
                balance: Balance {
                    qty: qty_micro,
                    cost,
                    reserve: reserve.unwrap_or(Money::zero(source.currency)),
                },
            };
            locked.receive(&source, valuation, receipt)
        }
        (
            "inventory.issue",
            Input::Issue {
                warehouse_id,
                qty_micro,
            },
        ) => {
            let source = pool(tx, position(warehouse_id), cmd.account_id).await?;
            locked.issue(&source, valuation, qty_micro, &posting)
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
            let account = to_account_id.unwrap_or_else(|| source.account.clone());
            let destination = pool(tx, destination, account).await?;
            locked.transfer(
                (&source, &destination),
                valuation,
                qty_micro,
                &posting,
                new_id("mov")?,
                StockId::generate,
            )
        }
        _ => return Err(invalid("movement fields do not match command")),
    }
    .map_err(problem)?;
    tx.apply(&plan).await?;
    let deltas = aggregate(plan.movements.iter().map(|m| {
        (
            Resource {
                scope_kind: ScopeKind::StockSku,
                warehouse_id: m.position.warehouse.clone(),
                item_variant_id: m.position.variant.clone(),
            },
            m.qty,
        )
    }))?;
    Ok(Posted {
        movement,
        movements: plan.movements.into_iter().map(|m| m.id).collect(),
        lots: plan.created.into_iter().map(|l| l.id).collect(),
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
            repo.adjust(resource, *delta, key).await?;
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
        let mut changes = Vec::new();
        for (resource, delta) in self.deltas {
            let qty = available(tx, org, &resource.warehouse_id, &resource.item_variant_id).await?;
            changes.push(json!({"warehouseId":resource.warehouse_id,"itemVariantId":resource.item_variant_id,"deltaQtyMicro":QtyMicro(delta),"availableQtyMicro":qty}));
        }
        let event =
            canonicalize_jcs_string(&json!({"movementIds":self.movements,"changes":changes}))
                .map_err(failure)?;
        tx.execute("INSERT INTO sys_outbox(event_id,org_id,topic,payload_jcs,status,occurred_at_ms,created_at_ms)
            VALUES($1,$2,'StockAtpChangedEvent',$3,'PENDING',$4,$4)",vec![new_id("evt")?.as_str().into(),org.as_str().into(),event.into(),now.into()]).await?;
        canonicalize_jcs_string(
            &json!({"aggregateId":self.movement,"movementIds":self.movements,"lotIds":self.lots}),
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
