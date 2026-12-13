mod acquiring_upgrade;
pub(crate) use acquiring_upgrade::upgrade_acquiring;
mod acquiring_repo;
mod forecast_repo;
mod treasury_repo;
pub(crate) const MIGRATION: &str = include_str!("../../sql/treasury/bank.sql");
use crate::{
    adapters::tax::transaction::Transaction, local_authority_anchor::LocalAuthorityAnchor,
    standalone_db_opener::SqliteLifecycleHost,
};
use aifina_core::{ProblemDetails, TenantCtx};
use aifina_ports::BoxFuture;
use aifina_tax::adapters::storage::failure;
use aifina_treasury::sync_worker::{BankWorkStore, Progress, Transition};
use futures_util::FutureExt;
use std::sync::{Arc, RwLock};
/// Local worker store. The external seal must still match the active writer.
pub struct SqliteBankStore(
    pub Arc<SqliteLifecycleHost>,
    pub Arc<RwLock<LocalAuthorityAnchor>>,
);
impl BankWorkStore for SqliteBankStore {
    fn apply<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        step: Transition,
        now: i64,
    ) -> BoxFuture<'a, Result<Progress, ProblemDetails>> {
        Box::pin(async move {
            crate::adapters::ru_tks::SqliteDeliveryStore(&self.0, &self.1)
                .with_writer(|conn| {
                    crate::engines::bank::storage::transition(
                        &mut Transaction(conn),
                        ctx,
                        step,
                        now,
                    )
                    .now_or_never()
                    .ok_or_else(|| failure("asynchronous SQLite work"))?
                })
                .await
        })
    }
}

impl crate::engines::bank::statement::StatementStore for Transaction<'_> {
    const PACK_HEX: &'static str = "hex(i.pack_bytes)";
    const BANK_LEDGER_ACCOUNT: &'static str = forecast_repo::BANK_LEDGER_ACCOUNT;
    fn lock_budget(
        &mut self,
        org: &str,
        id: &str,
    ) -> impl Future<Output = Result<(), ProblemDetails>> + Send {
        treasury_repo::lock(self, org, id)
    }
    fn account_balance(
        &mut self,
        org: &str,
        code: &str,
        currency: aifina_core::CurrencyCode,
        day: aifina_core::BusinessDate,
    ) -> impl Future<Output = Result<i64, ProblemDetails>> + Send {
        std::future::ready(
            self.0
                .query_row(
                    include_str!("../../sql/fx_revaluation/spot_balance.sql"),
                    rusqlite::params![org, "RSBU", code, currency.as_str(), day.to_string()],
                    |r| r.get(0),
                )
                .map_err(failure),
        )
    }
    fn create_payment_order_tx(
        &mut self,
        ctx: &TenantCtx,
        body: &str,
    ) -> impl Future<Output = Result<(), ProblemDetails>> + Send {
        let res = crate::engines::bank::payment_orders::create(self, ctx, body)
            .now_or_never()
            .ok_or_else(|| failure("asynchronous SQLite payment order write"))
            .and_then(|r| r.map(|_| ()));
        std::future::ready(res)
    }
    fn load_statement_row_tx(
        &mut self,
        ctx: &TenantCtx,
        id: &aifina_core::PrefixedUlid,
    ) -> impl Future<Output = Result<Option<aifina_treasury::dedup::StatementRow>, ProblemDetails>> + Send
    {
        let res = aifina_treasury::adapters::sql::statement_rows::load(
            self,
            ctx,
            "AND id=$2",
            vec![ctx.org_id.as_str().into(), id.as_str().into()],
        )
        .now_or_never()
        .ok_or_else(|| failure("asynchronous SQLite statement load"))
        .and_then(|r| r.map(|mut rows| rows.pop()));
        std::future::ready(res)
    }
}

#[test]
fn payment_order_smoke_direct_insert_rejects_nonzero_payer_kpp() -> rusqlite::Result<()> {
    let db = rusqlite::Connection::open_in_memory()?;
    db.execute_batch(
        "PRAGMA foreign_keys=ON; CREATE TABLE core_organization (id TEXT PRIMARY KEY) STRICT;",
    )?;
    db.execute_batch(MIGRATION)?;
    let org = aifina_core::OrgId::generate();
    let account = aifina_core::PaymentId::generate();
    let conn = aifina_core::PaymentId::generate();
    let order = aifina_core::PaymentId::generate();
    let payee = aifina_core::PartyId::generate();
    db.execute("INSERT INTO core_organization VALUES (?1)", [org.as_str()])?;
    db.execute("INSERT INTO bnk_connection (id,org_id,provider_code,proxyma_secret_ref) VALUES (?1,?2,'tochka','secret')",[conn.as_str(),org.as_str()])?;
    db.execute(
        "INSERT INTO bnk_account VALUES (?1,?2,?3,'12345678901234567890','123456789','RUB')",
        [account.as_str(), org.as_str(), conn.as_str()],
    )?;
    let sql = "INSERT INTO bnk_payment_order_58n (id,org_id,account_id,payee_party_id,order_kind,document_number,document_date,amount_minor,currency_code,state,purpose_24,payee_account,payee_bic,payer_status_101,payer_kpp_102,payee_kpp_103,kbk_104,municipality_105,uin_22,order_jcs) VALUES (?1,?2,?3,?4,'BUDGET_ENP_58N','42','2026-12-08',105,'RUB','DRAFT','test','12345678901234567890','123456789','01',?5,'123456789','12345678901234567890','0','0','{}')";
    let insert = |kpp| {
        db.execute(
            sql,
            [
                order.as_str(),
                org.as_str(),
                account.as_str(),
                payee.as_str(),
                kpp,
            ],
        )
    };
    assert_eq!(
        insert("123456789")
            .expect_err("CHECK")
            .sqlite_error()
            .map(|e| e.extended_code),
        Some(rusqlite::ffi::SQLITE_CONSTRAINT_CHECK)
    );
    assert_eq!(insert("0")?, 1);
    Ok(())
}
