//! Bind the shared adjustment workflow to the existing payroll transaction.
use std::collections::BTreeMap;

use super::{ProblemDetails, SqlitePayrollRepo};
use crate::adapters::finbridge::lock_close;
use crate::adapters::tax::transaction::Transaction;
use aifina_pack_ru_connector::payroll_adjustment::AdjustmentTransaction;
use aifina_ports::ports::payroll::{PayrollRepo, SyncRepoAdapter};
use aifina_tax::ports::TaxStorePort;
#[cfg(not(test))]
use aifina_tax_host::CountryPackHost as Host;
#[cfg(test)]
use native::Host;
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
    type Host = Host;

    fn is_local_store(&self) -> bool {
        true
    }

    fn pack_host(&self) -> Self::Host {
        Host
    }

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

// Only the runner boundary changes for the fast in-process writer tests.
#[cfg(test)]
mod native {
    use super::{Result, invalid};
    use aifina_core::canonicalize_jcs_string;
    use aifina_tax::{
        adapters::dispatch::{InstallRequest, PackHost},
        domain::pack::Archive,
        ports::CountryTaxPackRunner,
    };
    use aifina_tax_host::CountryPackHost;
    use serde_json::json;
    use sha2::{Digest, Sha256};

    pub(crate) struct Host;
    impl PackHost for Host {
        type Runner = Self;
        fn archive(&self, req: &InstallRequest) -> Result<Archive> {
            CountryPackHost.archive(req)
        }
        fn validate(&self, name: &str, xsd: &str, xml: &[u8]) -> Result<()> {
            CountryPackHost.validate(name, xsd, xml)
        }
        fn component(&self, module: &[u8], digest: &str, _org: &str, _now: i64) -> Result<Self> {
            if hex::encode(Sha256::digest(module)) != digest {
                return Err(invalid("component digest mismatch"));
            }
            Ok(Self)
        }
    }
    impl CountryTaxPackRunner for Host {
        fn run_period_procedure(&mut self, code: &str, batch: &str) -> Result<String> {
            let deltas = aifina_pack_ru_connector::payroll_tax::dispatch_procedure(code, batch)
                .map_err(|e| invalid(e.detail))?;
            let wire = deltas
                .into_iter()
                .map(|d| {
                    json!({
                        "entryKind": d.entry_kind,
                        "sign": d.sign,
                        "baseMinor": d.base_minor.to_string(),
                        "taxMinor": d.tax_minor.to_string(),
                        "account": d.gl_account_code,
                        "metadata": d.metadata_json,
                    })
                })
                .collect::<Vec<_>>();
            canonicalize_jcs_string(&wire).map_err(invalid)
        }
        fn compile_return(
            &mut self,
            _: &str,
            _: &str,
            _: &str,
            _: &[(String, i64)],
            _: &str,
        ) -> Result<Vec<u8>> {
            Err(invalid("unexpected filing in payroll writer test"))
        }
    }
}
