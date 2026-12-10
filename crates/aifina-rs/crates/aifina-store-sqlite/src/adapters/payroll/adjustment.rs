//! Bind the shared adjustment workflow to the existing payroll transaction.
use std::collections::BTreeMap;

use super::{ProblemDetails, SqlitePayrollRepo};
use crate::adapters::finbridge::lock_close;
use crate::adapters::tax::transaction::Transaction;
use aifina_pack_ru_connector::payroll_adjustment::AdjustmentTransaction;
use aifina_ports::ports::payroll::{PayrollRepo, SyncRepoAdapter};
use aifina_tax::ports::TaxStorePort;
use serde_json::Value;

pub(super) type Result<T> = std::result::Result<T, ProblemDetails>;
type Fields = BTreeMap<String, String>;

pub(super) fn invalid(e: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.payroll.invalid_adjustment", e.to_string()).with_status(422)
}

pub(super) fn conflict(e: &str) -> ProblemDetails {
    ProblemDetails::from_code("aifina.payroll.conflict", e).with_status(409)
}

pub(super) fn one(mut rows: Vec<Fields>) -> Result<Fields> {
    rows.pop()
        .filter(|_| rows.is_empty())
        .ok_or_else(|| invalid("expected one scoped payroll record"))
}

pub(super) fn field<'a>(v: &'a Value, k: &str) -> Result<&'a str> {
    v[k].as_str().ok_or_else(|| invalid(k))
}

pub(super) fn amount(row: &Fields, k: &str) -> Result<i64> {
    row[k].parse().map_err(invalid)
}

macro_rules! bind {
    ($($value:expr),* $(,)?) => {
        vec![$(aifina_tax::ports::Param::from($value)),*]
    };
}
pub(super) use bind;

impl AdjustmentTransaction for SqlitePayrollRepo<'_> {
    fn request_hash(&self) -> &str {
        &self.req_hash
    }

    fn data(&mut self) -> impl TaxStorePort {
        Transaction(self.conn)
    }

    async fn lock_period_close(&mut self) -> Result<()> {
        lock_close(&mut Transaction(self.conn), self.ctx.org_id.as_str()).await
    }

    fn payroll(&mut self) -> impl PayrollRepo {
        SyncRepoAdapter(self)
    }
}
