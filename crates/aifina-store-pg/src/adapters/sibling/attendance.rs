//! Attendance CommandBus on the production fenced tenant writer.
use crate::{
    PlacementRouter, TenantPrologueCtx,
    adapters::{settlement::PgSettlementRepository, tax::transaction::Transaction},
    begin_write_tx,
};
use aifina_core::{
    BusinessDate, PrefixedUlid, ProblemDetails, TenantCtx, domain::temporal::TemporalSlice,
    jcs_sha256_hex,
};
use aifina_ledger::domain::coa::BookScope;
use aifina_pack_ru_connector::payroll_attendance::{AttendanceTransaction, PayrollAccount};
use aifina_ports::{BoxFuture, CommandBus, CommandEnvelope, CommandReceipt};
use aifina_store_sqlite::adapters::sibling::{
    attendance::{Admission, write},
    attendance_sql,
};
use aifina_tax::ports::TaxStorePort;
type Result<T> = std::result::Result<T, ProblemDetails>;

impl AttendanceTransaction for PgSettlementRepository<'_> {
    fn data(&mut self) -> impl TaxStorePort {
        Transaction(self.conn)
    }
    async fn payroll_account(
        &mut self,
        book: BookScope,
        dir: Option<&str>,
        role: &str,
        slice: TemporalSlice,
    ) -> Result<PayrollAccount> {
        attendance_sql::account(
            &mut Transaction(self.conn),
            self.ctx,
            book,
            dir,
            role,
            slice,
        )
        .await
    }
    async fn payout_deadline(
        &mut self,
        date: BusinessDate,
        window: &str,
    ) -> Result<(PrefixedUlid, BusinessDate)> {
        attendance_sql::deadline(&mut Transaction(self.conn), self.ctx, date, window).await
    }
}
/// Request-bound writer using the HTTP admission permit and verified signing principal.
pub struct AttendanceWriter<'a> {
    /// Trusted placement router.
    pub router: &'a PlacementRouter,
    /// Signature binding.
    pub admission: &'a Admission,
    /// Current trusted time.
    pub now_ms: i64,
}
impl CommandBus for AttendanceWriter<'_> {
    fn dispatch<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        cmd: CommandEnvelope,
    ) -> BoxFuture<'a, Result<CommandReceipt>> {
        Box::pin(async move {
            if crate::current_pg_sandbox_mode() {
                return Err(aifina_bridges::sibling::denied());
            }
            if self.admission.is_catering() {
                self.admission.check(ctx, &cmd)?;
            }
            let digest =
                jcs_sha256_hex(&cmd.payload).map_err(aifina_bridges::sibling::deal::invalid)?;
            let route = self
                .router
                .resolve(ctx.org_id.as_str())
                .await
                .map_err(|e| e.to_problem_details())?;
            let prologue = TenantPrologueCtx::from_tenant_ctx(
                ctx,
                route.placement_epoch,
                &ctx.visible_direction_ids,
                ctx.read_sensitive,
                false,
            )
            .map_err(|e| e.to_problem_details())?;
            let (ctx, admission, now) = (ctx.clone(), self.admission.clone(), self.now_ms);
            // The RU projection borrows its transaction across local (non-Send) futures.
            let runtime = tokio::runtime::Handle::current();
            tokio::task::spawn_blocking(move || {
                runtime.block_on(async move {
                    let mut tx = begin_write_tx(&route.rw_pool, &prologue)
                        .await
                        .map_err(|e| e.to_problem_details())?;
                    let receipt = if admission.is_catering() {
                        crate::adapters::catering::apply(tx.conn(), &ctx, &cmd, &admission, now)
                            .await?
                    } else {
                        let mut repo = PgSettlementRepository::new(
                            tx.conn(),
                            &ctx,
                            now,
                            digest,
                            &cmd.idempotency_key,
                        );
                        write(&mut repo, &admission, &cmd, now).await?
                    };
                    tx.commit().await.map_err(|e| e.to_problem_details())?;
                    Ok(receipt)
                })
            })
            .await
            .map_err(aifina_bridges::sibling::unavailable)?
        })
    }
}
