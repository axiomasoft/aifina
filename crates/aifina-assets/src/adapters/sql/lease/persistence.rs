//! The shared transaction adapter writes a version fence, immutable schedule rows and sealed journal entries.
use super::super::helpers::{Result, conflict, id, invalid, text, value_batches};
use super::snapshot;
use crate::{
    commands::JournalEffect,
    lease::{
        DiscountMethod, LeaseKey, LeaseMode, LeaseRepository, commands::LeaseTransition,
        lifecycle_service::Lease,
    },
    model::AssetError,
};
use aifina_core::{BusinessDate, TenantCtx, canonicalize_jcs_string};
use aifina_ports::DualDbSqlTx;
use aifina_treasury::{
    acquiring::posting_service::Posting,
    adapters::sql::acquiring_journal::{AcquiringJournal, JournalMapping},
};
use serde_json::{Value, json};

pub(super) struct Repository<'a, D> {
    db: &'a mut D,
    ctx: &'a TenantCtx,
    key: LeaseKey,
    original: Option<Lease>,
    pending: Option<(LeaseTransition, String)>,
}

impl<D> LeaseRepository for Repository<'_, D> {
    fn load(&mut self, key: &LeaseKey) -> std::result::Result<Option<Lease>, AssetError> {
        if *key != self.key {
            return Err(AssetError::Invalid("lease key mismatch"));
        }
        Ok(self.original.clone())
    }

    fn save(
        &mut self,
        previous: Option<u64>,
        next: &LeaseTransition,
    ) -> std::result::Result<(), AssetError> {
        if next.lease.key() != &self.key
            || self.pending.is_some()
            || self.original.as_ref().map(Lease::version) != previous
        {
            return Err(AssetError::Invalid("lease version mismatch"));
        }
        let state = canonicalize_jcs_string(&next.lease)
            .map_err(|_| AssetError::Invalid("invalid lease snapshot"))?;
        self.pending = Some((next.clone(), state));
        Ok(())
    }
}

impl<'a, D: DualDbSqlTx + AcquiringJournal> Repository<'a, D> {
    pub(super) async fn open(db: &'a mut D, ctx: &'a TenantCtx, key: &LeaseKey) -> Result<Self> {
        let row = db
            .query_rows(
                "SELECT s.state_jcs, c.asset_id FROM fa_lease_state s
                 JOIN fa_lease_contract c ON c.org_id=s.org_id AND c.id=s.id WHERE s.org_id=$1 AND s.id=$2",
                vec![ctx.org_id.as_str().into(), key.contract_id.as_str().into()],
            )
            .await?
            .pop();
        let original = row
            .map(|r| {
                if text(&r, "asset_id")? != key.asset.asset_id.as_str() {
                    return Err(conflict("lease asset mismatch"));
                }
                let lease = snapshot(&r)?;
                if lease.key() != key {
                    return Err(invalid("inconsistent lease identity"));
                }
                Ok(lease)
            })
            .transpose()?;
        Ok(Self {
            db,
            ctx,
            key: key.clone(),
            original,
            pending: None,
        })
    }

    pub(super) async fn flush(self, date: BusinessDate, now: i64) -> Result<()> {
        let db = self.db;
        let ctx = self.ctx;
        let previous = self.original.as_ref().map(Lease::version);
        let (next, state) = self
            .pending
            .ok_or_else(|| invalid("missing lease transition"))?;
        let lease = &next.lease;
        let key = lease.key();
        let org = ctx.org_id.as_str();
        let contract = key.contract_id.as_str();
        let currency = lease.balances().liability.currency;
        if previous.is_none() {
            let inserted = db
                .execute(
                    "INSERT INTO fa_asset (org_id,id,asset_class,currency_code)
                     SELECT id,$2,'LEASE_PPA_01_03',functional_currency FROM core_organization WHERE id=$1 AND functional_currency=$3
                     ON CONFLICT(org_id,id) DO NOTHING",
                    vec![org.into(), key.asset.asset_id.as_str().into(), currency.as_str().into()],
                )
                .await?;
            if inserted != 1 {
                return Err(invalid(
                    "lease requires a new asset and functional currency",
                ));
            }
        }
        if self
            .original
            .as_ref()
            .is_none_or(|old| old.revision() != lease.revision())
        {
            append_revision(db, lease).await?;
        }
        let version = i64::try_from(lease.version()).map_err(invalid)?;
        let mut args = vec![org.into(), contract.into(), version.into(), state.into()];
        let statement = if let Some(prior) = previous {
            args.push(i64::try_from(prior).map_err(invalid)?.into());
            "UPDATE fa_lease_state SET version=$3,state_jcs=$4 WHERE org_id=$1 AND id=$2 AND version=$5"
        } else {
            "INSERT INTO fa_lease_state (org_id,id,version,state_jcs) VALUES($1,$2,$3,$4) ON CONFLICT(org_id,id) DO NOTHING"
        };
        if db.execute(statement, args).await? != 1 {
            return Err(conflict("lease version changed"));
        }
        if lease.is_terminated() {
            let count = db
                .execute(
                    "UPDATE fa_asset SET disposed_on=$3 WHERE org_id=$1 AND id=$2 AND disposed_on IS NULL",
                    vec![org.into(), key.asset.asset_id.as_str().into(), date.to_string().into()],
                )
                .await?;
            if count != 1 {
                return Err(conflict("lease asset already disposed"));
            }
        }
        let postings = |effects: &[JournalEffect]| {
            effects
                .iter()
                .map(|p| Posting {
                    debit: p.debit,
                    credit: p.credit,
                    amount: p.amount,
                })
                .collect::<Vec<_>>()
        };
        let effects = &next.effects;
        if !(effects.rsbu.is_empty() && effects.nu.is_empty()) {
            db.post(
                ctx,
                date,
                &JournalMapping::with_tax_postings(currency, postings(&effects.nu)),
                &postings(&effects.rsbu),
                &format!("{contract}/{version}"),
                now,
            )
            .await?;
        }
        Ok(())
    }
}

async fn append_revision(db: &mut impl DualDbSqlTx, lease: &Lease) -> Result<()> {
    let key = lease.key();
    let org = key.asset.org_id.as_str();
    let contract = key.contract_id.as_str();
    let revision = i64::from(lease.revision());
    let rev_id = if revision == 1 {
        key.contract_id.clone()
    } else {
        id("rev")?
    };
    let terms = lease.terms();
    let (method, num, den, pv) = match terms.discount {
        DiscountMethod::MonthlyNominal(rate) => ("MONTHLY_NOMINAL", rate.num(), rate.den(), 0),
        DiscountMethod::DailyAct365(rate) => ("DAILY_ACT_365", rate.num(), rate.den(), 0),
        DiscountMethod::XirrExact(pv) => ("XIRR_EXACT", 0, 0, pv.minor),
    };
    let label = |v: Value| {
        v.as_str()
            .map(str::to_owned)
            .ok_or_else(|| invalid("invalid lease convention"))
    };
    let first = lease
        .periods()
        .get(lease.posted_periods())
        .ok_or_else(|| invalid("missing future payments"))?;
    db.execute(
        "INSERT INTO fa_lease_contract
        (org_id,id,lease_contract_id,asset_id,currency_code,revision_seq,effective_on,accounting_mode,payment_timing,
         discount_method,rounding_mode,annual_rate_num,annual_rate_den,implicit_pv_minor,opening_rou_minor,opening_liability_minor)
        VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,CASE WHEN $10<>'XIRR_EXACT' THEN CAST($12 AS BIGINT) END,
               CASE WHEN $10<>'XIRR_EXACT' THEN CAST($13 AS BIGINT) END,NULLIF(CAST($14 AS BIGINT),0),$15,$16)",
        vec![
            org.into(),
            rev_id.as_str().into(),
            contract.into(),
            key.asset.asset_id.as_str().into(),
            first.opening.rou.currency.as_str().into(),
            revision.into(),
            terms.start.to_string().into(),
            label(json!(terms.mode))?.into(),
            label(json!(terms.timing))?.into(),
            method.into(),
            label(json!(terms.rounding))?.into(),
            num.into(),
            den.into(),
            pv.into(),
            first.opening.rou.minor.into(),
            first.opening.liability.minor.into(),
        ],
    )
    .await?;
    let periods = lease
        .periods()
        .iter()
        .enumerate()
        .skip(lease.posted_periods())
        .map(|(index, row)| {
            let rent = if terms.mode == LeaseMode::ShortOrLowValue {
                row.payment.net.minor
            } else {
                0
            };
            Ok([
                org.into(),
                id("lsp")?.as_str().into(),
                contract.into(),
                revision.into(),
                i64::try_from(index + 1).map_err(invalid)?.into(),
                row.from.to_string().into(),
                row.payment.until.to_string().into(),
                row.payment.net.minor.into(),
                row.payment.vat.minor.into(),
                rent.into(),
                row.opening.liability.minor.into(),
                row.interest.minor.into(),
                row.principal.minor.into(),
                row.closing.liability.minor.into(),
                row.opening.rou.minor.into(),
                row.depreciation.minor.into(),
                row.closing.rou.minor.into(),
            ])
        });
    for batch in value_batches(periods) {
        let (values, args) = batch?;
        db.execute(
            &format!(
                "INSERT INTO fa_lease_schedule
            (org_id,id,lease_contract_id,revision_seq,period_no,period_start,period_until,net_minor,vat_minor,rent_expense_minor,
             opening_liability_minor,interest_minor,principal_minor,closing_liability_minor,opening_rou_minor,depreciation_minor,closing_rou_minor)
            VALUES {values}"
            ),
            args,
        )
        .await?;
    }
    Ok(())
}
