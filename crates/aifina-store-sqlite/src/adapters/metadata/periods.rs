use super::{Repository, db, invalid};
use aifina_core::{BusinessDate, ProblemDetails};
impl Repository<'_> {
    /// Initialize a register period once. Existing closed epochs cannot be reopened here.
    pub(super) async fn open_register_period(
        &mut self,
        day: BusinessDate,
    ) -> Result<(), ProblemDetails> {
        if day.inner().day() != 1 {
            return Err(invalid("period must start on the first day of a month"));
        }
        let period = day.to_string();
        if self
            .conn
            .execute(
                include_str!("../../../sql/queries/metadata/open_register_period.sql"),
                rusqlite::params![
                    self.ctx.org_id.as_str(),
                    &period[..7],
                    self.ctx.actor_id.as_str(),
                    self.now
                ],
            )
            .map_err(db)?
            != 1
        {
            return Err(invalid("period already exists"));
        }
        Ok(())
    }
}
