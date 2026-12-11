//! Persisted stock lot lineage read and late cost-adjustment (`cost_adjustment`) posting.
mod signed;
use super::helpers::{LineSpec, PriorYearNuInput, build_line, evaluate_prior_year_nu, month_key};
use crate::{
    application::posting_pipeline::PostingPipeline,
    domain::{
        coa::{BookScope, LegSide},
        dimensions::{DimCode, ExtraDimTypeCode, HotDimensionSlots},
        journal::{JournalEntry, JournalPair, PostingGroup, ReconBridgeCode, invalid},
        periods::{
            delta_costing_allocator::{DeltaCostingAllocator, LotTransfer},
            five_date_vector::quarter,
            late_document_router::{CorrectionOrigin, LateDocumentRouter},
            vat_lineage_types::{
                LotLineageGraph, LotLineageRecord, LotRetainedSink, OwnedLotTransfer,
            },
        },
        settlement::PeriodLockState,
    },
    ports::periods::PeriodRoutingRepository,
};
use aifina_core::{
    BusinessDate, CurrencyCode, DocumentId, JournalEntryId, Money, PrefixedUlid, ProblemDetails,
    QtyMicro,
};
use serde::{Deserialize, Serialize};
pub use signed::{post_cost_adjustment_graph, terminal_key};
use std::collections::BTreeMap;

/// Persist a validated directed lot lineage graph in `fin_lot_lineage_edge`.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RecordLotLineageCommand {
    /// Lot identifier (`lot_01J...`).
    pub lot_id: PrefixedUlid,
    /// Root node key.
    pub root_node: String,
    /// Initial quantity of the lot.
    pub initial_qty: QtyMicro,
    /// Transfer edges between lineage nodes.
    pub transfers: Vec<OwnedLotTransfer>,
    /// Terminal retained sinks with their target accounts and economic dates.
    pub retained: Vec<LotRetainedSink>,
    /// Optional source receipt journal entry.
    pub source_entry_id: Option<JournalEntryId>,
}

/// Receipt returned by `record_lot_lineage`.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LotLineageReceipt {
    /// Persisted lot identifier.
    pub lot_id: PrefixedUlid,
    /// Number of lineage rows persisted.
    pub edge_count: usize,
}

/// Allocate late freight / transport costs over a persisted lot lineage without reposting shipments.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PostCostAdjustmentCommand {
    /// Source freight / additional cost document (`doc_header`).
    pub document_id: DocumentId,
    /// Stock lot whose persisted lineage graph will be allocated.
    pub lot_id: PrefixedUlid,
    /// Original economic date of the additional cost.
    pub economic_date: BusinessDate,
    /// Date on the signed primary cost document.
    pub doc_signed_on: BusinessDate,
    /// Current open posting date for the `cost_adjustment` entry.
    pub occurred_on: BusinessDate,
    /// Signed cost delta to allocate across terminal sinks.
    pub delta_cost: Money,
    /// Analytical hot slots (article/direction/party/contract).
    pub hot_slots: HotDimensionSlots,
    /// Interned dimension set attached to inventory accounts requiring extra dimensions.
    pub inventory_dimension_set_id: Option<PrefixedUlid>,
    /// Extra dimension values matching `inventory_dimension_set_id`.
    #[serde(default)]
    pub inventory_extra_dims: BTreeMap<ExtraDimTypeCode, PrefixedUlid>,
    /// Non-empty audit reason.
    pub reason: String,
}

/// Receipt returned by `post_cost_adjustment`.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CostAdjustmentReceipt {
    /// Sealed `cost_adjustment` statutory journal entry identifier.
    pub entry_id: JournalEntryId,
    /// Sealed posting group identifier.
    pub posting_group_id: JournalEntryId,
    /// Exact allocated minor-unit shares per terminal lineage node.
    pub allocations: BTreeMap<String, Money>,
    /// Amendment deltas persisted for prior-year sealed sold sinks (if any).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub amended_delta_ids: Vec<PrefixedUlid>,
}

fn allocate(
    root: &str,
    qty: QtyMicro,
    delta: Money,
    transfers: &[OwnedLotTransfer],
    retained: &[LotRetainedSink],
) -> Result<BTreeMap<String, Money>, ProblemDetails> {
    let transfers: Vec<LotTransfer<'_>> = transfers
        .iter()
        .map(|t| LotTransfer {
            from: t.from.as_str(),
            to: t.to.as_str(),
            quantity: t.quantity,
        })
        .collect();
    let sinks: Vec<(&str, QtyMicro)> = retained
        .iter()
        .map(|s| (s.node_key.as_str(), s.quantity))
        .collect();
    DeltaCostingAllocator::allocate(root, qty, delta, &transfers, &sinks)
}

/// Validate conservation & acyclicity via `DeltaCostingAllocator`, then persist lineage edges.
pub async fn record_lot_lineage<R: PeriodRoutingRepository>(
    repo: &mut R,
    cmd: RecordLotLineageCommand,
    now_ms: i64,
) -> Result<LotLineageReceipt, ProblemDetails> {
    allocate(
        &cmd.root_node,
        cmd.initial_qty,
        Money::new(1, CurrencyCode::RUB).map_err(invalid)?,
        &cmd.transfers,
        &cmd.retained,
    )?;

    let mut rows = vec![LotLineageRecord {
        id: PrefixedUlid::generate("lot").map_err(invalid)?,
        lot_id: cmd.lot_id.clone(),
        edge_kind: "initial".to_owned(),
        from_node: cmd.root_node.clone(),
        to_node: cmd.root_node,
        quantity: cmd.initial_qty,
        account_code: None,
        mgmt_account_code: None,
        target_economic_date: None,
        source_entry_id: cmd.source_entry_id.clone(),
        created_at_ms: now_ms,
    }];
    for t in cmd.transfers {
        rows.push(LotLineageRecord {
            id: PrefixedUlid::generate("lot").map_err(invalid)?,
            lot_id: cmd.lot_id.clone(),
            edge_kind: "transfer".to_owned(),
            from_node: t.from,
            to_node: t.to,
            quantity: t.quantity,
            account_code: None,
            mgmt_account_code: None,
            target_economic_date: None,
            source_entry_id: cmd.source_entry_id.clone(),
            created_at_ms: now_ms,
        });
    }
    for s in cmd.retained {
        rows.push(LotLineageRecord {
            id: PrefixedUlid::generate("lot").map_err(invalid)?,
            lot_id: cmd.lot_id.clone(),
            edge_kind: "retained".to_owned(),
            from_node: s.node_key.clone(),
            to_node: s.node_key,
            quantity: s.quantity,
            account_code: Some(s.account_code),
            mgmt_account_code: Some(s.mgmt_account_code),
            target_economic_date: Some(s.target_economic_date),
            source_entry_id: cmd.source_entry_id.clone(),
            created_at_ms: now_ms,
        });
    }
    for row in &rows {
        repo.record_lot_lineage_edge(row).await?;
    }
    Ok(LotLineageReceipt {
        lot_id: cmd.lot_id,
        edge_count: rows.len(),
    })
}

/// Read persisted lot lineage, allocate `delta_cost`, and seal one `cost_adjustment` group.
pub async fn post_cost_adjustment<R: PeriodRoutingRepository>(
    repo: &mut R,
    cmd: PostCostAdjustmentCommand,
    now_ms: i64,
) -> Result<CostAdjustmentReceipt, ProblemDetails> {
    if cmd.delta_cost.minor == 0 || cmd.reason.trim().is_empty() {
        return Err(invalid("nonzero delta cost and audit reason required"));
    }
    let graph = repo.read_lot_lineage(&cmd.lot_id).await?;
    post_graph(repo, cmd, graph, None, now_ms).await
}

async fn post_graph<R: PeriodRoutingRepository>(
    repo: &mut R,
    cmd: PostCostAdjustmentCommand,
    graph: LotLineageGraph,
    live_costs: Option<&BTreeMap<String, Money>>,
    now_ms: i64,
) -> Result<CostAdjustmentReceipt, ProblemDetails> {
    if cmd.lot_id != graph.lot_id || cmd.reason.trim().is_empty() {
        return Err(invalid("lineage lot mismatch or missing audit reason"));
    }
    let allocations = allocate(
        &graph.root_node,
        graph.initial_qty,
        cmd.delta_cost,
        &graph.transfers,
        &graph.retained,
    )?;
    if let Some(costs) = live_costs {
        signed::validate_terminals(&allocations, costs)?;
    }
    let policy = repo.load_statutory_policy(cmd.occurred_on).await?;
    policy.validate()?;
    let currency = cmd.delta_cost.currency;
    let zero = Money::zero(currency);
    let (side, payable_side) = if cmd.delta_cost.minor < 0 {
        (LegSide::Credit, LegSide::Debit)
    } else {
        (LegSide::Debit, LegSide::Credit)
    };

    let mut ordered_sinks: Vec<_> = graph
        .retained
        .into_iter()
        .filter(|s| allocations.get(&s.node_key).is_some_and(|m| m.minor != 0))
        .collect();
    ordered_sinks.sort_by(|a, b| a.node_key.cmp(&b.node_key));
    let payable_line_no = u16::try_from(ordered_sinks.len() + 1).map_err(invalid)?;

    let (mut rsbu_lines, mut mgmt_lines) = (Vec::new(), Vec::new());
    let (mut rsbu_pairs, mut mgmt_pairs) = (Vec::new(), Vec::new());
    let mut has_nu = false;
    let mut bridge = ReconBridgeCode::Identical;
    let mut pending_deltas = Vec::new();

    for (idx, sink) in ordered_sinks.iter().enumerate() {
        let line_no = u16::try_from(idx + 1).map_err(invalid)?;
        let share = *allocations
            .get(&sink.node_key)
            .ok_or_else(|| invalid("missing allocated share"))?;
        let sink_month = month_key(sink.target_economic_date);
        let (sink_state, _) = repo
            .read_book_period_state(BookScope::Rsbu, &sink_month)
            .await?;

        if cmd.occurred_on < sink.target_economic_date || cmd.occurred_on < cmd.economic_date {
            return Err(invalid("posting predates the sale or cost document"));
        }
        // A soft close needs an explicit redirect to an open posting month.
        let (economic, state) = if sink_state == PeriodLockState::SoftClosed {
            let (target, _) = repo
                .read_book_period_state(BookScope::Rsbu, &month_key(cmd.occurred_on))
                .await?;
            if target != PeriodLockState::Open {
                return Err(invalid("open redirect required"));
            }
            (cmd.occurred_on, target)
        } else {
            (sink.target_economic_date, sink_state)
        };
        let route = LateDocumentRouter {
            materiality: policy.materiality,
            simplified: policy.simplified,
        }
        .primary(share, economic, cmd.occurred_on, state)?;
        if bridge != ReconBridgeCode::PriorPeriodRestatement84
            && route.bridge != ReconBridgeCode::Identical
        {
            bridge = route.bridge;
        }
        let prior_year = route.origin != CorrectionOrigin::Operating;
        let (rsbu_code, origin_tag, mut nu_minor, tax_diff) = if prior_year {
            let code = match (route.origin, share.minor > 0) {
                (CorrectionOrigin::Equity, true) => &policy.roles.equity_expense_code,
                (CorrectionOrigin::Equity, false) => &policy.roles.equity_income_code,
                (_, true) => &policy.roles.pnl_expense_code,
                (_, false) => &policy.roles.pnl_income_code,
            };
            let origin = if route.origin == CorrectionOrigin::Equity {
                "equity_84"
            } else {
                "pnl_99"
            };
            let d = evaluate_prior_year_nu(
                repo,
                PriorYearNuInput {
                    policy: &policy,
                    doc_id: &cmd.document_id,
                    source_line_no: line_no,
                    signed_net: share,
                    economic_date: sink.target_economic_date,
                    detected_date: cmd.occurred_on,
                    origin: route.origin,
                    restatement_year: route.restatement_year,
                    now_ms,
                },
            )
            .await?;
            if let Some(delta) = d.pending_delta {
                pending_deltas.push(delta);
            }
            (code.as_str(), origin, d.nu_minor, d.tax_diff_code)
        } else {
            (sink.account_code.as_str(), "pnl_99", share.minor, None)
        };

        let rsbu_av = repo
            .resolve_account_version(BookScope::Rsbu, rsbu_code, cmd.occurred_on, now_ms)
            .await?;
        let mgmt_av = repo
            .resolve_account_version(
                BookScope::Mgmt,
                &sink.mgmt_account_code,
                cmd.occurred_on,
                now_ms,
            )
            .await?;
        if !rsbu_av.is_tax_tracked {
            nu_minor = 0;
        }
        has_nu |= nu_minor != 0;
        let nu_money = signed::magnitude(Money::new(nu_minor, currency).map_err(invalid)?)?;
        let pair = signed::pair(share, nu_money, line_no, payable_line_no)?;
        let dims = |av: &crate::domain::coa::AccountVersion| {
            if av
                .subkonto_schema
                .required_dims
                .iter()
                .any(|d| matches!(d, DimCode::Extra(_)))
            {
                (
                    cmd.inventory_dimension_set_id.clone(),
                    cmd.inventory_extra_dims.clone(),
                )
            } else {
                (None, BTreeMap::new())
            }
        };
        let (r_set, r_extra) = dims(&rsbu_av);
        let (m_set, m_extra) = dims(&mgmt_av);
        rsbu_lines.push(build_line(LineSpec {
            account_version_id: rsbu_av.id,
            side,
            amount: pair.base_amount,
            nu_amount: nu_money,
            hot_slots: cmd.hot_slots.clone(),
            dimension_set_id: r_set,
            extra_dims: r_extra,
            pbu18_origin: origin_tag,
            tax_diff_code: tax_diff,
        }));
        mgmt_lines.push(build_line(LineSpec {
            account_version_id: mgmt_av.id,
            side,
            amount: pair.base_amount,
            nu_amount: zero,
            hot_slots: cmd.hot_slots.clone(),
            dimension_set_id: m_set,
            extra_dims: m_extra,
            pbu18_origin: "pnl_99",
            tax_diff_code: None,
        }));
        mgmt_pairs.push(JournalPair {
            nu_amount: zero,
            ..pair.clone()
        });
        rsbu_pairs.push(pair);
    }

    let rsbu_ap = repo
        .resolve_account_version(
            BookScope::Rsbu,
            &policy.roles.payable_code,
            cmd.occurred_on,
            now_ms,
        )
        .await?;
    let mgmt_ap = repo
        .resolve_account_version(
            BookScope::Mgmt,
            &policy.roles.mgmt_payable_code,
            cmd.occurred_on,
            now_ms,
        )
        .await?;
    for (lines, av_id) in [(&mut rsbu_lines, rsbu_ap.id), (&mut mgmt_lines, mgmt_ap.id)] {
        lines.push(build_line(LineSpec {
            account_version_id: av_id,
            side: payable_side,
            amount: signed::magnitude(cmd.delta_cost)?,
            nu_amount: zero,
            hot_slots: cmd.hot_slots.clone(),
            dimension_set_id: None,
            extra_dims: BTreeMap::new(),
            pbu18_origin: "pnl_99",
            tax_diff_code: None,
        }));
    }

    let posting = PostingGroup {
        document_id: Some(cmd.document_id),
        economic_date: cmd.economic_date,
        doc_signed_on: cmd.doc_signed_on,
        edo_received_on: None,
        occurred_on: cmd.occurred_on,
        tax_period_nu: has_nu.then(|| quarter(cmd.occurred_on)),
        vat_period: None,
        vat_sheet_kind: None,
        functional_currency: currency,
        recon_bridge_code: bridge,
        entries: vec![
            JournalEntry {
                book_code: BookScope::Rsbu,
                occurred_on: None,
                lines: rsbu_lines,
                pairs: rsbu_pairs,
            },
            JournalEntry {
                book_code: BookScope::Mgmt,
                occurred_on: None,
                lines: mgmt_lines,
                pairs: mgmt_pairs,
            },
        ],
    };

    let sealed =
        PostingPipeline::commit_cost_adjustment(repo, posting, Some(cmd.reason), now_ms).await?;
    let entry_id = sealed
        .identities
        .first()
        .ok_or_else(|| invalid("missing cost adjustment entry"))?
        .id
        .clone();
    let mut amended_delta_ids = Vec::new();
    for mut delta in pending_deltas {
        delta.source_entry_id = entry_id.clone();
        repo.record_tax_amended_delta(&delta).await?;
        amended_delta_ids.push(delta.id);
    }

    Ok(CostAdjustmentReceipt {
        entry_id,
        posting_group_id: sealed.id,
        allocations,
        amended_delta_ids,
    })
}
