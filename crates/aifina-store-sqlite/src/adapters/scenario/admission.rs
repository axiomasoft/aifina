//! Issuer-bound categorization facts and transaction-time admission.
use super::*;
use aifina_authz::xpia::FrozenPlanBounds;
use aifina_core::{Money, PartyId, RoundingMode, canonicalize_jcs_bytes};
use aifina_ledger::domain::{coa::LegSide, journal::PostingGroup, settlement::PeriodLockState};
use aifina_ports::{Proposal, StructuredDiffPreview, scenario::StandingAuthorization};
use aifina_treasury::autopilot::*;
use ed25519_dalek::{Signature, VerifyingKey};

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Plan {
    pub run_id: PrefixedUlid,
    org_id: aifina_core::OrgId,
    grant_id: PrefixedUlid,
    engagement_epoch: i64,
    policy_epoch: u64,
    staff_epoch: u64,
    expires_at: i64,
    pub steps: Vec<Step>,
}

/// One server-resolved journal projection. The final posting is the pivot.
#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Step {
    pub tx_id: PrefixedUlid,
    fingerprint: String,
    party_id: PartyId,
    pub category: String,
    green: bool,
    /// Older signed bank rows carry no payment-timing assertion.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    prepayment: Option<bool>,
    confidence_nano: i64,
    median: Money,
    mad: Money,
    pub posting: PostingGroup,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Signed {
    pub plan: Plan,
    signature: String,
}
impl Signed {
    pub(super) fn verify(&self, ctx: &TenantCtx, now: i64) -> Result<(), ProblemDetails> {
        let p = &self.plan;
        if p.org_id != ctx.org_id || !p.current(ctx, now) {
            return Err(denied());
        }
        let mut ids = std::collections::BTreeSet::new();
        if !(1..=64).contains(&p.steps.len()) || !p.steps.iter().all(|s| ids.insert(&s.tx_id)) {
            return Err(invalid("expected distinct statement steps within 1..64"));
        }
        let mut bytes = [0; 32];
        hex::decode_to_slice(
            std::env::var("AIFINA_BANK_SOURCE_VERIFY_KEY_HEX").map_err(|_| denied())?,
            &mut bytes,
        )
        .map_err(|_| denied())?;
        let sig = Signature::from_slice(&hex::decode(&self.signature).map_err(|_| denied())?)
            .map_err(|_| denied())?;
        VerifyingKey::from_bytes(&bytes)
            .map_err(|_| denied())?
            .verify_strict(&canonicalize_jcs_bytes(p).map_err(invalid)?, &sig)
            .map_err(|_| denied())
    }
}
impl Plan {
    fn current(&self, ctx: &TenantCtx, now: i64) -> bool {
        self.expires_at > now / 1000
            && self.policy_epoch == ctx.policy_epoch
            && self.staff_epoch == ctx.staff_epoch
    }

    pub(super) async fn admit(
        &self,
        db: &mut impl TaxStorePort,
        ctx: &TenantCtx,
        step: &Step,
        now: i64,
        pg: bool,
    ) -> Result<PostingDecision, ProblemDetails> {
        let org = ctx.org_id.as_str();
        let share = if pg { " FOR SHARE" } else { "" };
        if pg {
            db.rows(
                "SELECT id FROM bnk_statement_tx WHERE org_id=$1 AND id=$2 FOR UPDATE",
                bind![org, step.tx_id.as_str()],
            )
            .await?;
        }
        let Some(row) =
            crate::engines::bank::statement::statement_row(db, ctx, &step.tx_id).await?
        else {
            return Ok(PostingDecision::Tier2(3));
        };
        let amount = row.entry.amount;
        let account = row.scope.account.as_str();
        let grant_lock = if pg {
            " FOR UPDATE OF g FOR SHARE OF t"
        } else {
            ""
        };
        let terms=db.rows(&format!("SELECT t.authorization_jcs FROM agt_bank_grant_terms t JOIN agt_autonomy_grants g ON (g.org_id,g.id)=(t.org_id,t.id)
           WHERE t.org_id=$1 AND t.id=$2 AND t.account_id=$3 AND NOT t.revoked AND t.expires_at_ms>$4 AND g.tenant_id=$5 AND g.engagement_epoch=$6 AND g.status='ACTIVE' AND g.issuer_identity_id=t.grantor_id{grant_lock}"),
           bind![org,self.grant_id.as_str(),account,now,ctx.tenant_id.as_str(),self.engagement_epoch]).await?;
        let Some(raw) = terms.first().and_then(|r| r.get("authorization_jcs")) else {
            return Ok(PostingDecision::Tier2(1));
        };
        let grant: StandingAuthorization = serde_json::from_str(raw).map_err(invalid)?;
        if !self.current(ctx, now) || grant.id != self.grant_id {
            return Ok(PostingDecision::Tier2(1));
        }
        let observations=db.rows(&format!("SELECT party_id,category,purpose_key,CAST(confirmed_count AS TEXT) AS count FROM org_categorization_memory WHERE org_id=$1 AND account_id=$2 AND (party_id=$3 OR purpose_key=$4) AND confirmed_count>0{share}"),
            bind![org,account,step.party_id.as_str(),row.entry.purpose.as_str()]).await?;
        let memories = observations
            .iter()
            .map(|r| {
                Ok(aifina_ports::scenario::CategorizationMemory {
                    org_id: ctx.org_id.clone(),
                    account_id: row.scope.account.clone(),
                    party_id: r["party_id"].parse().map_err(invalid)?,
                    category: r["category"].clone(),
                    purpose_key: r["purpose_key"].clone(),
                    confirmed_count: r["count"].parse().map_err(invalid)?,
                })
            })
            .collect::<Result<Vec<_>, ProblemDetails>>()?;
        let ranked = aifina_treasury::categorization_memory::TenantCategorizationMemoryRrf::rank(
            &ctx.org_id,
            &row.scope.account,
            &step.party_id,
            &row.entry.purpose,
            &memories,
        );
        let confirmations = memories
            .iter()
            .find(|m| {
                m.party_id == step.party_id
                    && m.purpose_key == row.entry.purpose
                    && m.category == step.category
                    && ranked
                        .first()
                        .is_some_and(|(category, _)| *category == m.category)
            })
            .map_or(0, |m| m.confirmed_count);
        let g = &step.posting;
        if step.fingerprint != row.econ_fp_sha256
            || g.functional_currency != amount.currency
            || g.occurred_on != row.entry.booking_date
            || g.economic_date != g.occurred_on
            || g.entries.is_empty()
            || g.entries.iter().any(|e| {
                e.effective_occurred_on(g) != g.occurred_on
                    || [LegSide::Debit, LegSide::Credit].into_iter().any(|side| {
                        e.lines
                            .iter()
                            .filter(|l| l.leg.side == side)
                            .try_fold(Money::zero(amount.currency), |sum, l| {
                                sum.checked_add(l.leg.amount)
                            })
                            .ok()
                            != Some(amount)
                    })
            })
        {
            return Ok(PostingDecision::Tier2(2));
        }
        let plan = FrozenPlanBounds::freeze(Proposal {
            org_id: ctx.org_id.clone(),
            plan_id: self.run_id.clone(),
            initiator_actor_id: ctx.actor_id.clone(),
            source_session_id: ctx.session_id.clone(),
            ability_key: "bank.statement.post".into(),
            target_id: step.tx_id.clone(),
            revision: 1,
            preview: StructuredDiffPreview {
                before: Money::zero(amount.currency),
                after: amount,
                rate: None,
                rounding_mode: RoundingMode::HalfUp,
            },
        })?;
        let period = match super::super::hitl::lock_periods(db, org, g.occurred_on, pg).await {
            Ok(()) => PeriodLockState::Open,
            Err(e) if e.status == 409 => PeriodLockState::HardClosed,
            Err(e) => return Err(e),
        };
        if step.median.currency != amount.currency || step.mad.currency != amount.currency {
            return Ok(PostingDecision::Tier2(9));
        }
        let decision = Tier3NineGatesEvaluator::evaluate_terms(
            "aifina_bank_post_tx_categorization",
            PostingEvidence {
                row: &row,
                plan: &plan,
                grant: None,
                counterparty_green: step.green
                    && super::super::legal_evidence::green(
                        db,
                        ctx,
                        &step.party_id,
                        row.entry.booking_date,
                        amount,
                        step.prepayment.unwrap_or(true),
                    )
                    .await?,
                period,
                history: CategoryHistory {
                    confirmations,
                    confidence_rate_nano: step.confidence_nano,
                    median_minor: step.median.minor,
                    mad_minor: step.mad.minor,
                },
            },
            Some(&grant),
            now / 1000,
        );
        if decision != PostingDecision::Tier3 {
            return Ok(decision);
        }
        if confirmations < 5 {
            return Ok(PostingDecision::Tier2(7));
        }
        if step.confidence_nano < 960_000_000 {
            return Ok(PostingDecision::Tier2(8));
        }
        if !Tier3NineGatesEvaluator::within_mad(
            amount.minor,
            step.median.minor,
            step.mad.minor.max(1),
            3_000_000_000,
        ) {
            return Ok(PostingDecision::Tier2(9));
        }
        let used=db.execute("UPDATE agt_autonomy_grants SET used_minor=used_minor+$4 WHERE org_id=$1 AND id=$2 AND tenant_id=$3 AND currency=$5 AND used_minor<=cap_minor-$4 AND status='ACTIVE' AND engagement_epoch=$6 AND issuer_identity_id=$7",
          bind![org,self.grant_id.as_str(),ctx.tenant_id.as_str(),amount.minor,amount.currency.as_str(),self.engagement_epoch,grant.grantor_id.as_str()]).await?;
        Ok(if used == 1 {
            PostingDecision::Tier3
        } else {
            PostingDecision::Tier2(6)
        })
    }
}
impl Step {
    pub(super) fn amount(&self) -> Result<Money, ProblemDetails> {
        self.posting
            .entries
            .first()
            .ok_or_else(|| invalid("empty posting"))?
            .lines
            .iter()
            .filter(|l| l.leg.side == LegSide::Debit)
            .try_fold(Money::zero(self.posting.functional_currency), |a, l| {
                a.checked_add(l.leg.amount)
            })
            .map_err(invalid)
    }
}
