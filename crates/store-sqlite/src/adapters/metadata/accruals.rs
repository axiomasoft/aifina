use super::{Repository, db, invalid};
use aifina_core::{PrefixedUlid, ProblemDetails};
use aifina_ledger::{
    domain::information::{Accrual, InformationVersion},
    ports::DocumentRepository,
};
use aifina_ports::ports::temporal::TemporalRepository;
use serde_json::Value;
impl Repository<'_> {
    pub(super) async fn register_command(
        &mut self,
        key: &str,
        v: &Value,
    ) -> Result<(), ProblemDetails> {
        match key {
            "accum.checkpoint" => {
                self.checkpoint(serde_json::from_value(v.clone()).map_err(invalid)?)
                    .await?
            }
            "register.period.open" => {
                self.open_register_period(
                    serde_json::from_value(v["date"].clone()).map_err(invalid)?,
                )
                .await?
            }
            "info.version.supersede" => {
                let v: InformationVersion = serde_json::from_value(v.clone()).map_err(invalid)?;
                let fact: Value = serde_json::from_str(v.value.as_jcs()).map_err(invalid)?;
                self.append_version(
                    self.ctx,
                    &v.resource_id,
                    &v.id,
                    v.previous.as_ref(),
                    v.valid,
                    self.now,
                    &fact,
                )
                .await?;
            }
            "calc.accrual.record" => {
                let a: Accrual = serde_json::from_value(v.clone()).map_err(invalid)?;
                a.validate()?;
                self.check_period(a.registration_period).await?;
                self.conn
                    .execute(
                        include_str!("../../../sql/queries/metadata/insert_accrual.sql"),
                        rusqlite::params![
                            self.ctx.org_id.as_str(),
                            a.id.as_str(),
                            a.registration_period.to_string(),
                            a.action_start.to_string(),
                            a.action_end.to_string(),
                            a.base_start.to_string(),
                            a.base_end.to_string(),
                            a.displaces_entry_id.as_ref().map(PrefixedUlid::as_str),
                            a.effective_days_milli,
                            a.amount.minor,
                            a.amount.currency.as_str()
                        ],
                    )
                    .map_err(db)?;
            }
            _ => {}
        }
        Ok(())
    }
}
