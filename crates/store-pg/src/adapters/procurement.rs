//! PostgreSQL procurement writer on the authorized placement and tenant transaction.
use super::{
    ru_vat::PgVatDriver, settlement::PgSettlementRepository, tax::transaction::Transaction,
};
use crate::{PlacementRouter, TenantPrologueCtx, begin_write_tx, with_pg_custody_context};
use aifina_bridges::sibling::deal::invalid;
use aifina_bridges::sibling::{denied, unavailable};
use aifina_core::{CommandReceiptId, ProblemDetails, TenantCtx, canonicalize_jcs_string};
use aifina_ledger::ports::settlement::SettlementRepository;
use aifina_ports::{BoxFuture, CommandBus, CommandEnvelope, CommandReceipt, DualDbSqlTx};
use aifina_store_sqlite::engines::{
    procurement::ProcurementTransaction,
    vat::{dispatch_dto::RuVatDispatchPort, sql_repo::SqlRuVatRepo},
};
use aifina_store_sqlite::{
    adapters::procurement::{Admission, COMMAND, local_repository, prepare},
    standalone_db_opener::SqliteLifecycleHost,
};
use aifina_tax::ports::TaxStorePort;
impl ProcurementTransaction for PgSettlementRepository<'_> {
    fn data(&mut self) -> impl TaxStorePort {
        Transaction(self.conn)
    }
    fn settlement_for_account(&mut self, cash_code: &str) -> impl SettlementRepository {
        let mut repo = PgSettlementRepository::new(
            self.conn,
            self.ctx,
            self.now_ms,
            self.request_hash.clone(),
            self.idempotency_key,
        );
        repo.statutory_cash_override = Some(cash_code.to_owned());
        repo
    }
    fn vat_books(&mut self) -> impl RuVatDispatchPort {
        SqlRuVatRepo(PgVatDriver::with_ctx(
            self.conn,
            self.ctx,
            self.idempotency_key,
        ))
    }
}
/// Routes the signed request through the eight-GUC prologue before applying any effects.
pub struct Writer<'a>(
    pub &'a PlacementRouter,
    pub &'a Admission,
    pub i64,
    pub bool,
);
impl CommandBus for Writer<'_> {
    fn dispatch<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        cmd: CommandEnvelope,
    ) -> BoxFuture<'a, Result<CommandReceipt, ProblemDetails>> {
        Box::pin(async move {
            if crate::current_pg_sandbox_mode() {
                return Err(denied());
            }
            let route = self
                .0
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
            let (ctx, a, now, permit) = (ctx.clone(), self.1.clone(), self.2, self.3);
            let runtime = tokio::runtime::Handle::current();
            tokio::task::spawn_blocking(move || {
                runtime.block_on(with_pg_custody_context(ctx.clone(), permit, async move {
                    let mut tx = begin_write_tx(&route.rw_pool, &prologue)
                        .await
                        .map_err(|e| e.to_problem_details())?;
                    let mut repo = PgSettlementRepository::new(
                        tx.conn(),
                        &ctx,
                        now,
                        a.digest().into(),
                        &cmd.idempotency_key,
                    );
                    let receipt = write(&mut repo, &a, &cmd, now).await?;
                    tx.commit().await.map_err(|e| e.to_problem_details())?;
                    Ok(receipt)
                }))
            })
            .await
            .map_err(unavailable)?
        })
    }
}
async fn write(
    repo: &mut impl ProcurementTransaction,
    a: &Admission,
    cmd: &CommandEnvelope,
    now: i64,
) -> Result<CommandReceipt, ProblemDetails> {
    let (coordinates, event) = prepare(repo, a, cmd, now).await?;
    let owner = repo.org_id();
    let org = owner.as_str();
    let mut db = repo.data();
    let key = format!("{COMMAND}/{}", cmd.idempotency_key);
    db.lock(org, &key).await?;
    let known=db.rows("SELECT result_json,idempotency_key,payload_sha256 FROM cmd_receipt WHERE org_id=$1 AND command_type=$2 AND (idempotency_key=$3 OR payload_sha256=$4)",[org,COMMAND,&key,a.digest()].map(Into::into).into()).await?;
    if known.iter().any(|r| r["payload_sha256"] != a.digest()) {
        return Err(ProblemDetails::from_code(
            "aifina.idempotency.fingerprint_mismatch",
            "occupied procurement key",
        )
        .with_status(409));
    }
    drop(db);
    let mut digest = [0; 32];
    hex::decode_to_slice(a.digest(), &mut digest).map_err(invalid)?;
    let result = aifina_store_sqlite::engines::procurement::apply(
        repo,
        &coordinates,
        event,
        &digest,
        &*a.custody,
        &*a.validator,
        now,
    )
    .await?;
    let mut receipt: CommandReceipt = if let Some(row) = known.first() {
        serde_json::from_str(&row["result_json"]).map_err(invalid)?
    } else {
        CommandReceipt {
            cmd_receipt_id: CommandReceiptId::generate(),
            idempotency_replayed: false,
            status_code: 200,
            data: serde_json::from_str(&result).map_err(invalid)?,
        }
    };
    if !known.iter().any(|r| r["idempotency_key"] == key) {
        let id = if known.is_empty() {
            receipt.cmd_receipt_id.clone()
        } else {
            CommandReceiptId::generate()
        };
        repo.data().execute("INSERT INTO cmd_receipt(org_id,id,command_type,idempotency_key,payload_sha256,status,status_code,result_json,created_at,updated_at) VALUES($1,$2,$3,$4,$5,'COMPLETED',200,$6,$7,$7)",vec![org.into(),id.as_str().into(),COMMAND.into(),key.into(),a.digest().into(),canonicalize_jcs_string(&receipt).map_err(invalid)?.into(),now.into()]).await?;
    }
    receipt.idempotency_replayed = !known.is_empty();
    Ok(receipt)
}
/// SQLite writer owning the reserved transaction through commit.
pub struct LocalWriter<'a>(pub &'a SqliteLifecycleHost, pub &'a Admission, pub i64);
impl CommandBus for LocalWriter<'_> {
    fn dispatch<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        cmd: CommandEnvelope,
    ) -> BoxFuture<'a, Result<CommandReceipt, ProblemDetails>> {
        Box::pin(async move {
            let tx = self.0.begin_immediate_write().await.map_err(unavailable)?;
            let (ctx, a, now) = (ctx.clone(), self.1.clone(), self.2);
            let rt = tokio::runtime::Handle::current();
            tokio::task::spawn_blocking(move || {
                let mut repo = local_repository(&tx, &ctx, now, a.digest(), &cmd.idempotency_key)?;
                let r = rt.block_on(write(&mut repo, &a, &cmd, now))?;
                drop(repo);
                tx.commit().map_err(unavailable)?;
                Ok(r)
            })
            .await
            .map_err(unavailable)?
        })
    }
}
