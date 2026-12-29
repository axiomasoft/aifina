//! RSBU posting plans for PBU 2/2008 progress, KS-2/KS-3 acceptance, retainage, and M-15 tolling.

use crate::domain::{
    acceptance::{AcceptanceInput, AcceptancePlan, plan_acceptance},
    progress::{EstimateRevision, ProgressBalances, ProgressPlan, plan_progress},
    retainage::{
        RetentionMovementPlan, RetentionOutcome, RetentionSide, RetentionState,
        apply_retention_outcome,
    },
};
use aifina_bridges::construction::M15OperationWire;
use aifina_core::{CurrencyCode, Money, PrefixedUlid, ProblemDetails, RationalRate};
use aifina_sdk::aifina_sdk_accounting::domain::{
    coa::BookScope,
    month_close::{
        deferred_tax::{DeferredTaxPlan, Pbu18BalanceService, Pbu18ReconciliationInput},
        inputs::{BalanceNature, DeferredTaxObjectInput, Pbu18Origin, PriorDeferredTaxBalance},
    },
};

use crate::policy::RuConstructionPolicy;

/// One RSBU journal entry produced by the RU construction orchestrator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConstructionEntry {
    /// Ledger book (`RSBU`).
    pub book: BookScope,
    /// Debit and credit RSBU account codes resolved from signed policy.
    pub accounts: [String; 2],
    /// Signed BU and NU amounts in minor units (`[bu_minor, nu_minor]`).
    pub amounts: [i64; 2],
    /// True for off-balance `I1b` entries.
    pub off_balance: bool,
    /// Stable operation tag (`VAT_RATE_TRANSITION`, `RETAINAGE_SEGREGATION`, etc.).
    pub tag: &'static str,
}

/// Sales-book VAT registration instruction emitted strictly at stage acceptance or UKD.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SalesBookInstruction {
    /// KVO code resolved from signed policy (`01` or `18`).
    pub kvo: String,
    /// Signed net tax base and VAT amount (`[tax_base_minor, vat_minor]`).
    pub amounts: [i64; 2],
    /// Applied rational VAT rate.
    pub vat_rate: RationalRate,
    /// Source document reference.
    pub doc_ref: String,
}

/// PBU 18/02 context passed into progress or acceptance close.
pub struct Pbu18CloseCtx<'a> {
    /// Contract object ULID.
    pub contract_ulid: &'a PrefixedUlid,
    /// Period `(ebt_bu_minor, current_tax_minor, closing_tax_wip_nu_minor)`.
    pub period_amounts: (i64, i64, i64),
    /// Opening TDs `(pbu2_net_td, tax_wip_td, loss_prov_td)`.
    pub opening_tds: (i64, i64, i64),
    /// Prior closing `09`/`77` snapshots.
    pub prior_pbu18: &'a [PriorDeferredTaxBalance],
    /// Verified `.atcp` pack digest.
    pub pack_sha256: &'a str,
}

/// Output bundle for period-end PBU 2/2008 recognition.
#[derive(Debug)]
pub struct ProgressBundle {
    /// Neutral progress domain plan.
    pub plan: ProgressPlan,
    /// RSBU balance entries.
    pub entries: Vec<ConstructionEntry>,
    /// Stage 9 PBU 18/02 deferred tax plan (`09`/`77`, `Pnl99`).
    pub deferred_tax: DeferredTaxPlan,
    /// Always empty prior to KS-2 signing.
    pub sales_book: Vec<SalesBookInstruction>,
}

/// Output bundle for KS-2/KS-3 acceptance.
#[derive(Debug)]
pub struct AcceptanceBundle {
    /// Neutral acceptance domain plan.
    pub plan: AcceptancePlan,
    /// RSBU balance & off-balance entries.
    pub entries: Vec<ConstructionEntry>,
    /// Stage 9 PBU 18/02 deferred tax plan.
    pub deferred_tax: DeferredTaxPlan,
    /// Sales-book KVO `01` instruction on 100% accepted volume.
    pub sales_book: Vec<SalesBookInstruction>,
}

fn push(
    out: &mut Vec<ConstructionEntry>,
    pol: &RuConstructionPolicy<'_>,
    r: (&str, &str),
    amt: [i64; 2],
    ob: bool,
    tag: &'static str,
) -> Result<(), ProblemDetails> {
    if amt == [0, 0] {
        return Ok(());
    }
    let accounts = [pol.account(r.0)?.into(), pol.account(r.1)?.into()];
    out.push(ConstructionEntry {
        book: BookScope::Rsbu,
        accounts,
        amounts: amt,
        off_balance: ob,
        tag,
    });
    Ok(())
}

fn pbu18(
    pol: &RuConstructionPolicy<'_>,
    c: &Pbu18CloseCtx<'_>,
    v: [i64; 3],
    cur: CurrencyCode,
) -> Result<DeferredTaxPlan, ProblemDetails> {
    let (ebt, cur_tax, wip_nu) = c.period_amounts;
    let mk = |cat: &str, kind: &str, nat, bu, nu, op| DeferredTaxObjectInput {
        pbu18_category: cat.into(),
        pbu18_origin: Pbu18Origin::Pnl,
        object_kind: kind.into(),
        balance_nature: nat,
        object_ulid: c.contract_ulid.clone(),
        carrying_bu_minor: bu,
        carrying_nu_minor: nu,
        opening_td_minor: op,
        rate: pol.profit_tax_rate,
        prior_rate: None,
        source_document_id: None,
    };
    let pbu2 = if v[1] > 0 {
        mk(
            "PBU2_CONTRACT",
            "PBU2_OVERBILLED",
            BalanceNature::Liability,
            v[1],
            0,
            c.opening_tds.0,
        )
    } else {
        mk(
            "PBU2_CONTRACT",
            "PBU2_UNBILLED",
            BalanceNature::Asset,
            v[0],
            0,
            c.opening_tds.0,
        )
    };
    let mut objs = vec![
        pbu2,
        mk(
            "PBU2_TAX_WIP",
            "TAX_WIP_20",
            BalanceNature::Asset,
            0,
            wip_nu,
            c.opening_tds.1,
        ),
    ];
    if v[2] != 0 || c.opening_tds.2 != 0 {
        objs.push(mk(
            "PBU2_LOSS_PROVISION",
            "LOSS_PROV_96",
            BalanceNature::Liability,
            v[2],
            0,
            c.opening_tds.2,
        ));
    }
    let recon = Pbu18ReconciliationInput {
        ebt_bu_minor: ebt,
        perm_diff_signed_minor: 0,
        unclassified_bu_nu_pnl_diff_minor: 0,
        current_tax_6804_minor: cur_tax,
        prior_period_tax_pnl99_minor: 0,
        stage8_rounded_terms_k: 0,
    };
    let close_pol = pol.pbu18_policy(c.pack_sha256)?;
    Pbu18BalanceService::compute(&objs, c.prior_pbu18, recon, &close_pol, cur)
}

/// Plans period-end PBU 2/2008 RSBU postings and PBU 18/02 (`09`/`77`) without Sales Book VAT.
pub fn plan_ru_progress(
    pol: &RuConstructionPolicy<'_>,
    key: &str,
    rev: &EstimateRevision,
    costs_and_billed: (Money, Money, Money),
    prior: ProgressBalances,
    c: &Pbu18CloseCtx<'_>,
) -> Result<ProgressBundle, ProblemDetails> {
    let (incurred, period_cost, billed) = costs_and_billed;
    let p = plan_progress(
        key,
        rev,
        incurred,
        billed,
        prior,
        (pol.vat_rate, pol.rounding),
    )?;
    let d = |i: usize| p.deltas[i].as_ref().map_or(0, |y| y.delta.minor);
    let mut e = Vec::new();
    let mut b = |r, a, t| push(&mut e, pol, r, a, false, t);
    b(
        ("unbilled_revenue_asset", "sales_revenue"),
        [d(0), 0],
        "PBU2_UNBILLED",
    )?;
    b(
        ("sales_vat", "deferred_vat_pbu2"),
        [d(2), 0],
        "PBU2_DEFERRED_VAT",
    )?;
    b(
        ("sales_revenue", "overbilled_contract_liability"),
        [d(1), 0],
        "PBU2_OVERBILLED",
    )?;
    b(
        ("cogs", "main_production"),
        [period_cost.minor, 0],
        "PBU2_COGS_BU",
    )?;
    b(
        ("other_expense", "expected_loss_provision"),
        [d(3), 0],
        "PBU2_LOSS_PROVISION",
    )?;
    let v = [
        p.unbilled_net.minor,
        p.targets.overbilled_liability.minor,
        p.targets.loss_provision.minor,
    ];
    let dt = pbu18(pol, c, v, rev.contract_price_net.currency)?;
    Ok(ProgressBundle {
        plan: p,
        entries: e,
        deferred_tax: dt,
        sales_book: Vec::new(),
    })
}

/// Plans KS-2/KS-3 acceptance RSBU postings, `VAT_RATE_TRANSITION`, KVO `01` Sales Book, and PBU 18/02.
pub fn plan_ru_acceptance(
    pol: &RuConstructionPolicy<'_>,
    input: &AcceptanceInput,
    cost: Money,
    doc: &str,
    c: &Pbu18CloseCtx<'_>,
) -> Result<AcceptanceBundle, ProblemDetails> {
    let p = plan_acceptance(input)?;
    let (c_gross, c_net, rel_vat) = p.closed_unbilled;
    let (new_vat, tr_delta) = p.newly_vat_and_transition;
    let mut e = Vec::new();
    let mut b = |r, a, t| push(&mut e, pol, r, a, false, t);
    b(
        ("buyer_receivable", "unbilled_revenue_asset"),
        [c_gross.minor, 0],
        "KS2_CLOSE_UNBILLED",
    )?;
    b(
        ("buyer_receivable", "sales_revenue"),
        [p.revenue_gross_delta.minor, p.works_net.minor],
        "KS2_REVENUE",
    )?;
    b(
        ("cogs", "main_production"),
        [cost.minor, p.tax_wip_split.0.minor],
        "KS2_COGS",
    )?;
    b(
        ("deferred_vat_pbu2", "vat_payable"),
        [rel_vat.minor, 0],
        "KS2_RELEASE_76N",
    )?;
    b(("sales_vat", "vat_payable"), [new_vat.minor, 0], "KS2_VAT")?;
    b(
        ("sales_vat", "vat_payable"),
        [tr_delta.minor, 0],
        "VAT_RATE_TRANSITION",
    )?;
    b(
        ("retainage_contractor_asset", "buyer_receivable"),
        [p.retainage_and_payable.0.minor, 0],
        "RETAINAGE_SEGREGATION",
    )?;
    push(
        &mut e,
        pol,
        ("disputed_ks_off_balance", "off_balance_bridge"),
        [p.disputed_net.minor, 0],
        true,
        "KS2_DISPUTED_OB",
    )?;
    let mut sb = Vec::new();
    if p.works_net.minor > 0 {
        let kvo = pol.kvo("kvo_shipment")?.into();
        let amounts = [p.works_net.minor, p.vat_full.minor];
        sb.push(SalesBookInstruction {
            kvo,
            amounts,
            vat_rate: input.vat.0,
            doc_ref: doc.into(),
        });
    }
    let dt = pbu18(
        pol,
        c,
        [input.prior.net.minor - c_net.minor, 0, 0],
        input.claimed_and_accepted.0.currency,
    )?;
    Ok(AcceptanceBundle {
        plan: p,
        entries: e,
        deferred_tax: dt,
        sales_book: sb,
    })
}

/// Plans RU retainage outcome entry and optional KVO `18` corrective VAT instruction.
pub fn plan_ru_retainage(
    pol: &RuConstructionPolicy<'_>,
    st: &RetentionState,
    out: &RetentionOutcome,
    amt: Money,
    doc: &str,
) -> Result<
    (
        RetentionMovementPlan,
        ConstructionEntry,
        Option<SalesBookInstruction>,
    ),
    ProblemDetails,
> {
    let p = apply_retention_outcome(st, out, amt)?;
    let r = match st.side {
        RetentionSide::ContractorAsset => "retainage_contractor_asset",
        RetentionSide::CustomerLiability => "retainage_customer_liability",
    };
    let mut e = Vec::new();
    let app = p.applied_and_open.0.minor;
    let sb = match out {
        RetentionOutcome::PriceReductionUkd { vat, .. } => {
            let (net, v) = (p.reduction_and_vat.0.minor, p.reduction_and_vat.1.minor);
            push(
                &mut e,
                pol,
                ("sales_revenue", r),
                [-app, -net],
                false,
                "RETAINAGE_UKD",
            )?;
            let kvo = pol.kvo("kvo_ukd")?.into();
            Some(SalesBookInstruction {
                kvo,
                amounts: [-net, -v],
                vat_rate: vat.0,
                doc_ref: doc.into(),
            })
        }
        RetentionOutcome::DamageClaim => {
            push(
                &mut e,
                pol,
                ("damage_claim", r),
                [app, 0],
                false,
                "RETAINAGE_DAMAGE_7602",
            )?;
            None
        }
        RetentionOutcome::ReleaseToArAp => {
            push(
                &mut e,
                pol,
                ("buyer_receivable", r),
                [app, 0],
                false,
                "RETAINAGE_RELEASE",
            )?;
            None
        }
        RetentionOutcome::WrittenOffLimitation => {
            push(
                &mut e,
                pol,
                ("other_expense", r),
                [app, 0],
                false,
                "RETAINAGE_LIMITATION",
            )?;
            None
        }
    };
    Ok((p, e.remove(0), sb))
}

/// Maps contractor tolling M-15 operations to strictly off-balance (`I1b`) RSBU entries.
pub fn plan_ru_tolling_off_balance(
    pol: &RuConstructionPolicy<'_>,
    op: M15OperationWire,
    amt: Money,
) -> Result<ConstructionEntry, ProblemDetails> {
    let mut e = Vec::new();
    let (roles, tag) = match op {
        M15OperationWire::ReceiptM15 => (
            ("tolling_storage_off_balance", "off_balance_bridge"),
            "M15_RECEIPT_OB",
        ),
        M15OperationWire::IssueToSite => (
            ("tolling_site_off_balance", "tolling_storage_off_balance"),
            "M15_TO_SITE_OB",
        ),
        _ => (
            ("off_balance_bridge", "tolling_site_off_balance"),
            "M15_DISPOSAL_OB",
        ),
    };
    push(&mut e, pol, roles, [amt.minor, 0], true, tag)?;
    Ok(e.remove(0))
}
