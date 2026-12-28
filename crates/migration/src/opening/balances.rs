use super::*;
use crate::{
    OpenItemRow, OsvBalanceRow,
    mapper::ai_coa_mapper::{AiCoaMapper, ConfirmationPackage, EconomicClass},
    normalize::party_inn_kpp_dedup::DonorBalance,
    posting::{
        dual_000_opening_poster::{OpeningPlan, OpeningPosition},
        seven_subledgers_seeder::Subledger,
    },
    reconcile::three_gate_service::reconcile_opening,
};
use aifina_core::{ActorId, QtyMicro};
use aifina_ledger::domain::{
    coa::{AccountClass, LegInput, LegSide},
    journal::{JournalEntry, JournalLine, JournalPair, PostingGroup, ReconBridgeCode},
};
use std::collections::BTreeSet;

#[derive(Deserialize)]
struct Staged {
    role: String,
    amount: Option<Money>,
    account: Option<String>,
    analytical: Option<bool>,
    balances: Option<Amounts>,
}
#[derive(Deserialize)]
struct Amounts {
    closing: [Money; 2],
}
async fn chart(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    date: BusinessDate,
) -> Result<BTreeMap<String, PrefixedUlid>, ProblemDetails> {
    let rows=db.rows("SELECT v.code,v.id FROM fin_account_version v JOIN fin_account a ON a.org_id=v.org_id AND a.id=v.account_id WHERE v.org_id=$1 AND a.book_scope='SHARED' AND v.is_postable AND v.superseded_by_id IS NULL AND v.valid_from<=$2 AND (v.valid_to IS NULL OR v.valid_to>$2)",vec![ctx.org_id.as_str().into(),date.to_string().into()]).await?;
    rows.into_iter()
        .map(|r| {
            Ok((
                r["code"].clone(),
                PrefixedUlid::parse(&r["id"]).map_err(failure)?,
            ))
        })
        .collect()
}
/// Construct a balanced journal group for an approved pair of account versions.
pub fn group(
    date: BusinessDate,
    debit: &PrefixedUlid,
    credit: &PrefixedUlid,
    amount: Money,
    base: Money,
) -> Result<PostingGroup, ProblemDetails> {
    let bridge = ReconBridgeCode::Identical;
    let zero = Money::new(0, base.currency).map_err(invalid)?;
    let lines =
        [(debit, LegSide::Debit), (credit, LegSide::Credit)].map(|(id, side)| JournalLine {
            leg: LegInput {
                account_version_id: id.clone(),
                side,
                amount,
                base_amount: base,
                hot_slots: Default::default(),
                extra_dims: Default::default(),
            },
            nu_amount: zero,
            qty_micro: QtyMicro(0),
            dimension_set_id: None,
            pbu18_origin: None,
            tax_diff_code: None,
            tax_calculation_id: None,
        });
    let entries = bridge
        .books()
        .iter()
        .map(|book| JournalEntry {
            book_code: *book,
            occurred_on: None,
            lines: lines.to_vec(),
            pairs: vec![JournalPair {
                debit_line_no: 1,
                credit_line_no: 2,
                base_amount: base,
                nu_amount: zero,
            }],
        })
        .collect();
    Ok(PostingGroup {
        document_id: None,
        economic_date: date,
        doc_signed_on: date,
        edo_received_on: None,
        occurred_on: date,
        tax_period_nu: None,
        vat_period: None,
        vat_sheet_kind: None,
        functional_currency: base.currency,
        recon_bridge_code: bridge,
        entries,
    })
}
pub(super) async fn document_group(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    date: BusinessDate,
    debit: &str,
    credit: &str,
    amount: Money,
) -> Result<PostingGroup, ProblemDetails> {
    let versions = chart(db, ctx, date).await?;
    let version = |code: &str| {
        versions
            .get(code)
            .ok_or_else(|| invalid("missing postable chart account"))
    };
    group(date, version(debit)?, version(credit)?, amount, amount)
}
pub(super) async fn post(
    db: &mut impl OpeningStore,
    ctx: &TenantCtx,
    p: &Package,
    reviewer: &str,
    now: i64,
) -> Result<Certificate, ProblemDetails> {
    let date = p.cutoff_date.checked_add_days(-1).map_err(invalid)?;
    let versions = chart(db, ctx, date).await?;
    let mut classes = BTreeMap::new();
    for m in p.mappings.values() {
        if !versions.contains_key(&m.target)
            || classes
                .insert(m.target.clone(), m.target_class)
                .is_some_and(|c| c != m.target_class)
        {
            return Err(invalid("unknown or conflicting mapping target"));
        }
    }
    let mapper = AiCoaMapper::from_profiles(&BTreeMap::new(), &BTreeMap::new(), &classes)
        .map_err(invalid)?;
    let mut decisions = BTreeMap::new();
    let reviewer = ActorId::parse(reviewer).map_err(invalid)?;
    for (source, m) in &p.mappings {
        let d = mapper
            .map(
                &ctx.org_id,
                &p.run_id,
                source,
                m.source_class,
                Some(&m.target),
            )
            .map_err(invalid)?;
        if d.mapping().target != m.target {
            return Err(invalid("ambiguous target for existing code"));
        }
        let approved = ConfirmationPackage {
            reviewer: reviewer.clone(),
            approved: d.mapping().clone(),
        };
        decisions.insert(source, d.confirm(&approved).map_err(invalid)?);
    }
    let args = vec![ctx.org_id.as_str().into(), p.batch_id.as_str().into()];
    let batch = db
        .rows(
            "SELECT donor_profile_jcs FROM imp_batch b WHERE b.org_id=$1 AND b.id=$2 AND b.total_rows=(SELECT count(*) FROM imp_row r WHERE r.org_id=b.org_id AND r.batch_id=b.id)",
            args.clone(),
        )
        .await?
        .pop()
        .ok_or_else(|| invalid("missing or incomplete staged batch"))?;
    let (_, _, status): (
        serde::de::IgnoredAny,
        serde::de::IgnoredAny,
        BTreeMap<String, String>,
    ) = serde_json::from_str(&batch["donor_profile_jcs"])
        .map_err(|_| invalid("batch requires verified adapter manifest"))?;
    let rows=db.rows("SELECT id,raw FROM imp_row WHERE org_id=$1 AND batch_id=$2 AND NOT is_sensitive ORDER BY id",args).await?;
    let mut paid_controls = BTreeMap::new();
    let mut donors = Vec::new();
    let mut seed_ids = BTreeSet::new();
    for r in rows {
        let row: Staged = serde_json::from_str(&r["raw"]).map_err(invalid)?;
        if row.role == "CONTROL_OSV" {
            if row.analytical != Some(false) {
                return Err(invalid("unresolved analytical identity"));
            }
            donors.push((
                row.account
                    .ok_or_else(|| invalid("missing staged account"))?,
                row.balances
                    .ok_or_else(|| invalid("missing control balance"))?
                    .closing,
            ));
        } else if Subledger::ALL.iter().any(|k| k.role() == row.role) {
            if row.role == Subledger::UsnPaidLots.role() {
                paid_controls.insert(
                    r["id"].clone(),
                    row.amount
                        .ok_or_else(|| invalid("missing donor paid-lot control"))?,
                );
            }
            seed_ids.insert((row.role, r["id"].clone()));
        }
    }
    if donors.is_empty() {
        return Err(invalid("missing trial balance"));
    }
    let mut positions = vec![];
    let mut control = vec![];
    let mut fx = BTreeMap::new();
    for (source, [debit, credit]) in &donors {
        let d = decisions
            .get(source)
            .ok_or_else(|| invalid("mapping confirmation missing"))?;
        let target = &d.mapping().target;
        let mut original = [*debit, *credit];
        if let Some(pin) = &p.mappings[source].historic_fx {
            if fx.insert(source, pin).is_some() {
                return Err(invalid("ambiguous historical exchange quote"));
            }
            pin.verify([*debit, *credit], p.currency, date)?;
            original = pin.closing;
        }
        for ((side, base_amount), amount) in [(LegSide::Debit, *debit), (LegSide::Credit, *credit)]
            .into_iter()
            .zip(original)
        {
            if amount.minor < 0 {
                return Err(invalid("negative sided control"));
            }
            let balance = DonorBalance {
                code: source,
                side,
                is_postable: true,
                class: if d.mapping().from_class == EconomicClass::OffBalance {
                    AccountClass::OffBalance
                } else {
                    AccountClass::Balance
                },
                amount,
                base_amount,
                qty: None,
                archive_vat: None,
                is_tax_tracked_nu: false,
            }
            .normalize()
            .map_err(invalid)?;
            positions.push(OpeningPosition {
                balance,
                subconto: None,
                mapping: Some(d),
            });
        }
        let mut args = scoped(ctx, &p.run_id);
        args.extend([
            new_id("osv")?,
            p.donor_id.as_str().into(),
            target.as_str().into(),
            debit.minor.into(),
            credit.minor.into(),
        ]);
        db.execute("INSERT INTO imp_onec_osv_staging(tenant_id,org_id,run_id,id,donor_id,account_code,opening_debit_minor,opening_credit_minor,turnover_debit_minor,turnover_credit_minor,closing_debit_minor,closing_credit_minor) VALUES($1,$2,$3,$4,$5,$6,$7,$8,0,0,$7,$8)",args).await?;
        control.push(OsvBalanceRow {
            account: target.clone(),
            opening_debit_minor: debit.minor,
            opening_credit_minor: credit.minor,
            closing_debit_minor: debit.minor,
            closing_credit_minor: credit.minor,
            ..Default::default()
        });
    }
    let plan = OpeningPlan::build(&ctx.org_id, &p.run_id, p.cutoff_date, p.currency, positions)
        .map_err(invalid)?;
    if plan.entries().is_empty() {
        return Err(invalid("empty opening"));
    }
    let mut usn = vec![];
    let mut seeds = BTreeMap::new();
    for role in Subledger::ALL {
        let rows = p.seeds.get(role.role()).map_or(&[][..], Vec::as_slice);
        let mut projected = vec![];
        for r in rows {
            if !seed_ids.remove(&(role.role().into(), r.row_id.to_string()))
                || r.debit.currency != p.currency
                || r.credit.currency != p.currency
            {
                return Err(invalid("invalid subledger source or currency"));
            }
            if role == Subledger::UsnPaidLots {
                let amount = paid_controls
                    .get(r.row_id.as_str())
                    .ok_or_else(|| invalid("missing tax register control"))?;
                if amount.currency != p.currency {
                    return Err(invalid("tax register currency mismatch"));
                }
                usn.push(OsvBalanceRow {
                    account: r.account.clone(),
                    closing_debit_minor: amount.minor,
                    ..Default::default()
                });
            }
            projected.push(OpenItemRow {
                account: r.account.clone(),
                open_debit_minor: r.debit.minor,
                open_credit_minor: r.credit.minor,
                ..Default::default()
            });
        }
        seeds.insert(role, projected);
        let mut args = scoped(ctx, &p.run_id);
        args.extend([
            new_id("sed")?,
            p.donor_id.as_str().into(),
            role.role().into(),
            canonicalize_jcs_string(rows).map_err(failure)?.into(),
        ]);
        db.execute("INSERT INTO imp_subledger_opening(tenant_id,org_id,run_id,id,donor_id,role,seeds_jcs) VALUES($1,$2,$3,$4,$5,$6,$7)",args).await?;
    }
    if !seed_ids.is_empty()
        || p.seeds
            .keys()
            .any(|r| !Subledger::ALL.iter().any(|s| s.role() == r))
    {
        return Err(invalid("unmatched subledger evidence"));
    }
    let settings = db
        .rows(
            "SELECT CAST(settings AS TEXT) AS settings FROM core_organization WHERE id=$1",
            vec![ctx.org_id.as_str().into()],
        )
        .await?
        .pop()
        .ok_or_else(|| invalid("missing organization"))?;
    let settings: serde_json::Value =
        serde_json::from_str(&settings["settings"]).map_err(invalid)?;
    let profile: registers::Accounts = settings
        .get("accounts")
        .map(|v| serde_json::from_value(v.clone()))
        .transpose()
        .map_err(invalid)?
        .unwrap_or_default();
    for row in &control {
        if profile.advance(&row.account).is_some()
            && (row.closing_debit_minor != 0 || row.closing_credit_minor != 0)
            && !seeds[&Subledger::AdvanceVat]
                .iter()
                .any(|r| r.account == row.account)
        {
            return Err(conflict("advance seed missing"));
        }
    }
    let recon = reconcile_opening(&plan, &control, &status, &seeds, &usn).map_err(invalid)?;
    let suspense = recon.gates.gate1.suspense(p.currency).map_err(invalid)?;
    if !recon.gates.gate2.passed || !recon.gates.gate3.passed {
        return Err(conflict("opening reconciliation failed"));
    }
    for (source, m) in &p.mappings {
        let mut args = scoped(ctx, &p.run_id);
        args.extend([
            new_id("map")?,
            p.donor_id.as_str().into(),
            source.as_str().into(),
            m.target.as_str().into(),
        ]);
        db.execute("INSERT INTO imp_account_map(tenant_id,org_id,run_id,id,donor_id,source_code,target_code,status,confirmation_id) VALUES($1,$2,$3,$4,$5,$6,$7,'CONFIRMED',$3)",args).await?;
    }
    let mut posted = vec![];
    for (i, e) in plan.entries().iter().enumerate() {
        let (dr, cr) = if e.side == LegSide::Debit {
            (e.account.as_str(), e.contra)
        } else {
            (e.contra, e.account.as_str())
        };
        let version = |code: &str| {
            versions
                .get(code)
                .ok_or_else(|| invalid(format!("missing postable version for {code}")))
        };
        let posting = group(date, version(dr)?, version(cr)?, e.amount, e.base_amount)?;
        posted.push(
            db.journal(
                ctx,
                "ledger.post_manual_memo",
                canonicalize_jcs_string(&posting).map_err(failure)?,
                &format!("{}-{i}", p.run_id),
                now,
            )
            .await?,
        );
    }
    let mut blocker = None;
    if let Some(delta) = suspense {
        let target = profile
            .suspense
            .as_deref()
            .filter(|s| !s.starts_with("000"))
            .ok_or_else(|| invalid("MigrationSuspense mapping required"))?;
        let amount = Money::new(
            delta
                .minor
                .checked_abs()
                .ok_or_else(|| invalid("suspense overflow"))?,
            p.currency,
        )
        .map_err(invalid)?;
        let (dr, cr) = if delta.minor > 0 {
            (target, "000.BAL")
        } else {
            ("000.BAL", target)
        };
        let posting = document_group(db, ctx, date, dr, cr, amount).await?;
        let entry = db
            .journal(
                ctx,
                "ledger.post_manual_memo",
                canonicalize_jcs_string(&posting).map_err(failure)?,
                &format!("{}-suspense", p.run_id),
                now,
            )
            .await?;
        blocker = Some(
            serde_json::json!({"role":"MigrationSuspense","delta":delta,"entryId":entry,"account":target}),
        );
    }
    let booked = plan
        .entries()
        .iter()
        .zip(&posted)
        .map(|(e, id)| ((e.account.clone(), e.side == LegSide::Debit), id.clone()))
        .collect();
    registers::apply(db, ctx, p, date, &profile, &booked, now).await?;
    let accounts: BTreeSet<_> = plan.entries().iter().map(|e| &e.account).collect();
    let evidence = serde_json::json!({
        "runId":p.run_id,"orgId":ctx.org_id,"donorId":p.donor_id,"reviewer":reviewer,
        "openingDate":date,"entries":posted,"accounts":accounts,"historicFx":fx,
        "periodCloseBlocker":blocker,"gates":recon.gates,"subledgers":status
    });
    Ok(Certificate {
        run: p.run_id.clone(),
        evidence: canonicalize_jcs_string(&evidence).map_err(failure)?,
    })
}
