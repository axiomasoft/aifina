//! Read-only posting preview for saved primary drafts and snapshot token verification.
//!
//! Computes preliminary register movements and book journal pairs without write locks or
//! mutations, binding confirmation to the exact document revision, resources, posting policy,
//! period lock epoch, and caller authorization context.
#![forbid(unsafe_code)]

use super::{
    PrimaryPostingPolicy, build_base_posting_group, compute_accepted_control_totals, field, load,
    load_posting_policy, preview_movements, visible,
};
use crate::{invalid, model::PrimaryDocument};
use aifina_core::{
    BusinessDate, CurrencyCode, DocumentId, PrefixedUlid, ProblemDetails, TenantCtx, WireMoney,
    jcs_sha256_hex,
};
use aifina_ledger::domain::balance::Resource;
use aifina_ports::QueryPage;
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use aifina_tax::{adapters::dispatch::verify_org, ports::TaxStorePort};

const PREVIEW_DOMAIN: &str = "aifina.docs.posting_preview.v1";

/// Read-only snapshot of the operational register period lock for a document's economic date.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PeriodLockState {
    /// Lock status (`OPEN`, `SOFT_CLOSED`, `HARD_CLOSED`, `BFO_APPROVED_SEALED`, or `MISSING`).
    pub status: String,
    /// Monotonic lock epoch (`0` when the period row is absent).
    pub epoch: i64,
}

impl PeriodLockState {
    fn is_open(&self) -> bool {
        self.status == "OPEN" && self.epoch > 0
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PreviewTokenInput<'a> {
    domain: &'static str,
    tenant_id: &'a str,
    org_id: &'a str,
    actor_id: &'a str,
    actor_kind: &'a str,
    active_role_id: &'a str,
    visible_direction_ids: &'a str,
    read_sensitive: bool,
    policy_epoch: u64,
    staff_epoch: u64,
    operational_unit_id: Option<&'a str>,
    scope_attrs: &'a BTreeMap<String, String>,
    doc_id: &'a str,
    draft_revision: i64,
    direction_id: &'a str,
    economic_date: String,
    currency: &'a str,
    doc_digest: &'a str,
    resources_digest: &'a str,
    policy_digest: &'a str,
    period_lock_status: &'a str,
    period_lock_epoch: i64,
}

pub(crate) struct PreviewTokenArgs<'a> {
    pub ctx: &'a TenantCtx,
    pub doc: &'a PrimaryDocument,
    pub draft_revision: i64,
    pub direction_id: &'a str,
    pub resources: &'a BTreeMap<PrefixedUlid, Resource>,
    pub policy: &'a PrimaryPostingPolicy,
    pub period_lock: &'a PeriodLockState,
}

fn period_id(date: BusinessDate) -> String {
    let raw = date.to_string();
    raw.get(..7).unwrap_or(&raw).to_owned()
}

pub(crate) async fn load_period_lock(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    date: BusinessDate,
) -> Result<PeriodLockState, ProblemDetails> {
    let rows = db
        .rows(
            "SELECT lock_status, CAST(lock_epoch AS TEXT) AS lock_epoch \
             FROM fin_period_lock \
             WHERE org_id=$1 AND book_code='REGISTER' AND period_id=$2",
            vec![ctx.org_id.as_str().into(), period_id(date).into()],
        )
        .await?;
    let Some(row) = rows.first() else {
        return Ok(PeriodLockState {
            status: "MISSING".into(),
            epoch: 0,
        });
    };
    let status = field(row, "lock_status")?.to_owned();
    let epoch: i64 = field(row, "lock_epoch")?.parse().map_err(invalid)?;
    Ok(PeriodLockState { status, epoch })
}

fn digests_and_token(
    args: &PreviewTokenArgs<'_>,
) -> Result<(String, String, String, String), ProblemDetails> {
    let doc_digest = jcs_sha256_hex(args.doc).map_err(invalid)?;
    let resources_digest = jcs_sha256_hex(args.resources).map_err(invalid)?;
    let policy_digest = jcs_sha256_hex(args.policy).map_err(invalid)?;
    let actor_kind = format!("{:?}", args.ctx.actor_kind);
    let input = PreviewTokenInput {
        domain: PREVIEW_DOMAIN,
        tenant_id: args.ctx.tenant_id.as_str(),
        org_id: args.ctx.org_id.as_str(),
        actor_id: args.ctx.actor_id.as_str(),
        actor_kind: &actor_kind,
        active_role_id: &args.ctx.active_role_id,
        visible_direction_ids: &args.ctx.visible_direction_ids,
        read_sensitive: args.ctx.read_sensitive,
        policy_epoch: args.ctx.policy_epoch,
        staff_epoch: args.ctx.staff_epoch,
        operational_unit_id: args.ctx.operational_unit_id.as_deref(),
        scope_attrs: &args.ctx.scope_attrs,
        doc_id: args.doc.header.id.as_str(),
        draft_revision: args.draft_revision,
        direction_id: args.direction_id,
        economic_date: args.doc.header.economic_date.to_string(),
        currency: args.doc.header.totals.gross.currency.as_str(),
        doc_digest: &doc_digest,
        resources_digest: &resources_digest,
        policy_digest: &policy_digest,
        period_lock_status: &args.period_lock.status,
        period_lock_epoch: args.period_lock.epoch,
    };
    let token = jcs_sha256_hex(&input).map_err(invalid)?;
    Ok((doc_digest, resources_digest, policy_digest, token))
}

fn preview_error(code: &'static str, detail: &'static str) -> ProblemDetails {
    ProblemDetails::from_code(code, detail).with_status(409)
}

/// Enforce freshness of a caller-supplied or policy-required posting preview token.
pub(crate) async fn verify_preview_token(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    doc: &PrimaryDocument,
    draft_revision: i64,
    policy: &PrimaryPostingPolicy,
    resources: &BTreeMap<PrefixedUlid, Resource>,
    submitted: Option<&str>,
) -> Result<(), ProblemDetails> {
    if !policy.require_posting_preview && submitted.is_none() {
        return Ok(());
    }
    let Some(token) = submitted else {
        return Err(preview_error(
            "aifina.ledger.preview_required",
            "Posting requires a fresh previewToken for the saved draft",
        ));
    };
    let header_rows = db
        .rows(
            "SELECT direction_id FROM doc_header WHERE org_id=$1 AND id=$2 AND status='DRAFT'",
            vec![ctx.org_id.as_str().into(), doc.header.id.as_str().into()],
        )
        .await?;
    let direction_id = header_rows
        .first()
        .and_then(|r| r.get("direction_id"))
        .map(String::as_str)
        .ok_or_else(super::hidden)?;
    let period_lock = load_period_lock(db, ctx, doc.header.economic_date).await?;
    let (_, _, _, expected) = digests_and_token(&PreviewTokenArgs {
        ctx,
        doc,
        draft_revision,
        direction_id,
        resources,
        policy,
        period_lock: &period_lock,
    })?;
    if token != expected {
        return Err(preview_error(
            "aifina.ledger.preview_stale",
            "Posting preview is stale; review the current consequences before posting",
        ));
    }
    Ok(())
}

async fn resolve_preview_items(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    doc: &PrimaryDocument,
    date: BusinessDate,
    currency: CurrencyCode,
    policy: &PrimaryPostingPolicy,
    book: &str,
) -> Result<Vec<Value>, ProblemDetails> {
    let Some(group) = build_base_posting_group(db, ctx, doc, date, currency, policy).await? else {
        return Ok(Vec::new());
    };
    let Some(entry) = group
        .entries
        .iter()
        .find(|e| e.book_code.as_str().eq_ignore_ascii_case(book))
    else {
        return Ok(Vec::new());
    };
    let mut codes = BTreeMap::<String, String>::new();
    for line in &entry.lines {
        let vid = line.leg.account_version_id.as_str();
        if codes.contains_key(vid) {
            continue;
        }
        let rows = db
            .rows(
                "SELECT code FROM fin_account_version WHERE org_id=$1 AND id=$2",
                vec![ctx.org_id.as_str().into(), vid.into()],
            )
            .await?;
        let code = rows
            .first()
            .and_then(|r| r.get("code"))
            .ok_or_else(|| invalid("missing account version code"))?;
        codes.insert(vid.to_owned(), code.clone());
    }
    let mut items = Vec::with_capacity(entry.pairs.len());
    for pair in &entry.pairs {
        let debit_vid = entry
            .lines
            .get(usize::from(pair.debit_line_no.saturating_sub(1)))
            .ok_or_else(|| invalid("invalid preview debit line"))?
            .leg
            .account_version_id
            .as_str();
        let credit_vid = entry
            .lines
            .get(usize::from(pair.credit_line_no.saturating_sub(1)))
            .ok_or_else(|| invalid("invalid preview credit line"))?
            .leg
            .account_version_id
            .as_str();
        let amount = WireMoney::new(pair.base_amount.minor, pair.base_amount.currency);
        items.push(json!({
            "debit_account": codes.get(debit_vid).ok_or_else(|| invalid("missing debit code"))?,
            "credit_account": codes.get(credit_vid).ok_or_else(|| invalid("missing credit code"))?,
            "amount": amount,
        }));
    }
    Ok(items)
}

fn wire_amounts(net: i64, vat: i64, gross: i64, currency: CurrencyCode) -> Value {
    json!({
        "net": WireMoney::new(net, currency),
        "vat": WireMoney::new(vat, currency),
        "gross": WireMoney::new(gross, currency),
    })
}

/// Build read-only consequences for a `DRAFT`, or preserve the committed journal preview for `POSTED`.
pub(crate) async fn posting_preview(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    id: &DocumentId,
    book: &str,
) -> Result<QueryPage, ProblemDetails> {
    verify_org(db, ctx).await?;
    if !ctx.read_sensitive {
        return Ok(QueryPage {
            data: json!({"items": []}),
            next_cursor: None,
        });
    }
    let rows = db
        .rows(
            "SELECT status, direction_id, CAST(draft_revision AS TEXT) AS revision, \
                    CAST(ext AS TEXT) AS ext \
             FROM doc_header WHERE org_id=$1 AND id=$2",
            vec![ctx.org_id.as_str().into(), id.as_str().into()],
        )
        .await?;
    let Some(row) = rows
        .first()
        .filter(|r| visible(ctx, r.get("direction_id").map_or("", String::as_str)))
    else {
        return Ok(QueryPage {
            data: json!({"items": []}),
            next_cursor: None,
        });
    };
    let status = field(row, "status")?;
    if status != "DRAFT" {
        return crate::workbench::posted_preview(db, ctx, id, book).await;
    }
    let direction_id = field(row, "direction_id")?.to_owned();
    let draft_revision: i64 = field(row, "revision")?.parse().map_err(invalid)?;
    let ext: Value = serde_json::from_str(field(row, "ext")?).map_err(invalid)?;
    let doc = load(db, ctx, id).await?;
    let currency = doc.header.totals.gross.currency;
    let date = doc.header.economic_date;
    let period_lock = load_period_lock(db, ctx, date).await?;
    let totals = compute_accepted_control_totals(&doc, currency)?;

    let (resources, resources_error) = match ext.get("resources") {
        Some(v) if !v.is_null() => {
            match serde_json::from_value::<BTreeMap<PrefixedUlid, Resource>>(v.clone()) {
                Ok(map) => (Some(map), None),
                Err(e) => (None, Some(e.to_string())),
            }
        }
        _ => (None, None),
    };
    let (preliminary_movements, movement_error) = match (&resources, &resources_error) {
        (Some(map), None) => match preview_movements(db, ctx, &doc, map).await {
            Ok(moves) => (
                moves
                    .into_iter()
                    .map(|m| {
                        json!({
                            "resource": m.resource,
                            "qtyMicro": m.delta.0.to_string(),
                            "amount": WireMoney::new(m.amount, currency),
                        })
                    })
                    .collect::<Vec<_>>(),
                None,
            ),
            Err(e) => (Vec::new(), Some(e.code)),
        },
        (_, Some(err)) => (Vec::new(), Some(err.clone())),
        (None, None) => (Vec::new(), None),
    };

    let (policy, policy_error) = match load_posting_policy(db, ctx).await {
        Ok(p) => (Some(p), None),
        Err(e) => (None, Some(e.code)),
    };
    let (items, items_error) = match &policy {
        Some(p) => match resolve_preview_items(db, ctx, &doc, date, currency, p, book).await {
            Ok(v) => (v, None),
            Err(e) => (Vec::new(), Some(e.code)),
        },
        None => (Vec::new(), None),
    };

    let lines: Vec<Value> = doc
        .lines
        .iter()
        .map(|l| {
            let resource = resources.as_ref().and_then(|m| m.get(&l.id));
            json!({
                "id": l.id,
                "qtyScaled11": l.qty_scaled_11.raw().to_string(),
                "acceptedQtyScaled11": l.accepted_qty_scaled_11.map(|q| q.raw().to_string()),
                "priceScaled11": l.price_scaled_11.raw().to_string(),
                "totals": l.totals,
                "resource": resource,
            })
        })
        .collect();

    let (doc_digest, resources_digest, policy_digest, preview_token) = match (&policy, &resources) {
        (Some(p), Some(r)) => {
            let (d, res, pol, tok) = digests_and_token(&PreviewTokenArgs {
                ctx,
                doc: &doc,
                draft_revision,
                direction_id: &direction_id,
                resources: r,
                policy: p,
                period_lock: &period_lock,
            })?;
            (Some(d), Some(res), Some(pol), Some(tok))
        }
        _ => (None, None, None, None),
    };

    let post_allowed = period_lock.is_open()
        && resources.is_some()
        && movement_error.is_none()
        && policy_error.is_none()
        && items_error.is_none();

    let mut data = json!({
        "items": items,
        "documentStatus": "DRAFT",
        "draftRevision": draft_revision,
        "directionId": direction_id,
        "economicDate": date.to_string(),
        "totals": wire_amounts(totals.net_minor, totals.vat_minor, totals.gross_minor, currency),
        "lines": lines,
        "preliminaryMovements": preliminary_movements,
        "periodLock": period_lock,
        "policyEpoch": ctx.policy_epoch,
        "staffEpoch": ctx.staff_epoch,
        "postAllowed": post_allowed,
    });
    if let Some(obj) = data.as_object_mut() {
        if let Some(tok) = preview_token {
            obj.insert("previewToken".into(), json!(tok));
        }
        if let Some(d) = doc_digest {
            obj.insert("docDigest".into(), json!(d));
        }
        if let Some(r) = resources_digest {
            obj.insert("resourcesDigest".into(), json!(r));
        }
        if let Some(p) = policy_digest {
            obj.insert("policyDigest".into(), json!(p));
        }
        if let Some(p) = &policy {
            obj.insert(
                "requirePostingPreview".into(),
                json!(p.require_posting_preview),
            );
        }
        if let Some(err) = movement_error {
            obj.insert("movementError".into(), json!(err));
        }
        if let Some(err) = policy_error.or(items_error) {
            obj.insert("policyError".into(), json!(err));
        }
    }
    Ok(QueryPage {
        data,
        next_cursor: None,
    })
}
