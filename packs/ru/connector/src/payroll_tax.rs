//! Statutory payroll procedures and movements on the payroll writer's locked transaction.
mod cash;
mod contributions;

use crate::usn::{Installed, conflict, field, invalid, number, one, parse};
use aifina_core::{BusinessDate, CurrencyCode, Money, PrefixedUlid, ProblemDetails, TenantCtx};
use aifina_tax::{
    adapters::dispatch::PackHost,
    ports::{Param, TaxStorePort},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub use aifina_pack_ru_wasm::dispatch_procedure;
pub use cash::Cash;
pub use contributions::ContributionPolicy;
type Result<T> = std::result::Result<T, ProblemDetails>;
type Amounts = BTreeMap<String, Money>;
macro_rules! args { ($($v:expr),* $(,)?) => {vec![$(Param::from($v)),*]} }
use args;

/// Person-level source derived by the writer after admission and locking.
pub struct Source<'a> {
    /// Verified organization, role and complete sensitive direction scope.
    pub ctx: &'a TenantCtx,
    /// Payout or monthly calculation.
    pub id: &'a PrefixedUlid,
    /// Person and posting direction resolved from employment.
    pub subject: (&'a PrefixedUlid, &'a PrefixedUlid),
    /// Cash date or contribution accounting date.
    pub date: BusinessDate,
    /// Functional currency.
    pub currency: CurrencyCode,
    /// Pinned digest from the adjustment snapshot.
    pub digest: String,
    /// Writer's knowledge timestamp.
    pub now: i64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Delta {
    entry_kind: String,
    account: String,
    sign: i8,
    base_minor: String,
    tax_minor: String,
    metadata: String,
}
impl Delta {
    fn signed(&self, raw: &str) -> Result<i64> {
        let n: i64 = raw.parse().map_err(invalid)?;
        if n < 0 || !matches!(self.sign, -1 | 1) {
            return Err(invalid("invalid payroll delta"));
        }
        Ok(n * i64::from(self.sign))
    }
}
fn add(a: i64, b: i64) -> Result<i64> {
    a.checked_add(b)
        .ok_or_else(|| invalid("payroll accumulator overflow"))
}
fn increment(map: &mut Amounts, key: &str, money: Money) -> Result<()> {
    let v = map.entry(key.into()).or_insert(Money::zero(money.currency));
    *v = v.checked_add(money).map_err(invalid)?;
    Ok(())
}

impl Source<'_> {
    fn org(&self) -> &str {
        self.ctx.org_id.as_str()
    }
    fn person(&self) -> &str {
        self.subject.0.as_str()
    }
    fn money(&self, n: i64) -> Result<Money> {
        Money::new(n, self.currency).map_err(invalid)
    }
    fn year(&self) -> i64 {
        i64::from(self.date.inner().year())
    }
    fn check(&self) -> Result<()> {
        if !self.ctx.read_sensitive || self.ctx.visible_direction_ids != "*" {
            return Err(crate::tks::approval::forbidden());
        }
        Ok(())
    }
    async fn run(
        &self,
        db: &mut impl TaxStorePort,
        host: &impl PackHost,
        code: &str,
        batch: Value,
    ) -> Result<Vec<Delta>> {
        let row = one(
            db,
            "SELECT id AS pack_id,manifest_jcs,pack_data_jcs FROM tax_pack_install
            WHERE tenant_id=$1 AND org_id=$2 AND content_sha256=$3 AND status='ACTIVE'
            AND installed_at_ms <= $4 AND module_bytes IS NOT NULL",
            args![
                self.ctx.tenant_id.as_str(),
                self.org(),
                self.digest.as_str(),
                self.now
            ],
        )
        .await?;
        let raw = Installed::read(&row)?
            .run_deltas(db, host, self.ctx, self.now, code, batch)
            .await?;
        parse(&raw)
    }
    fn identity(&self, kind: &str, delta: i64) -> Result<Vec<Param>> {
        Ok(args![
            self.org(),
            PrefixedUlid::generate("mov").map_err(invalid)?.to_string(),
            self.person(),
            self.subject.1.as_str(),
            self.id.as_str(),
            kind,
            self.currency.as_str(),
            self.digest.as_str(),
            delta
        ])
    }
    async fn snapshot(&self, db: &mut impl TaxStorePort, key: &str, value: i64) -> Result<()> {
        let id = PrefixedUlid::generate("tax").map_err(invalid)?;
        db.execute("INSERT INTO tax_payer_state(org_id,id,party_id,metric_key,period_year,as_of,value_minor,created_at,source_watermark,rebuilt_at,raw_decimal)
            SELECT $1,$2,$3,$4,$5,$6,$7,$8,COALESCE(MAX(source_watermark),0)+1,$8,$9 FROM tax_payer_state
            WHERE org_id=$1 AND party_id=$3 AND metric_key=$4 AND period_year=$5",args![self.org(),id.as_str(),self.person(),key,self.year(),self.date.to_string(),value,self.now,self.currency.as_str()]).await?;
        Ok(())
    }
}
