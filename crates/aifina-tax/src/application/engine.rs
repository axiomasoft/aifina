//! Typed tax facade over the authorized command and semantic query boundaries.
use crate::{
    domain::quote::Quote,
    ports::contracts::{
        AsOf, EventReceipt, InstallReceipt, InstallRequest, ProvisionRequest, ReturnReceipt,
        ReturnRequest, Reverse, TaxContext, ThresholdEvaluation,
    },
};
use aifina_core::{BusinessDate, OrgId, ProblemDetails, TaxId, TenantCtx};
use aifina_ports::{CommandBus, CommandEnvelope, QueryRequest, SemanticQuery};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::future::Future;

/// Typed, jurisdiction-independent entry points for authenticated callers.
pub trait TaxEngine: Send + Sync {
    /// Activate a signed release.
    fn install_pack(
        &self,
        ctx: &TenantCtx,
        req: InstallRequest,
    ) -> impl Future<Output = Result<InstallReceipt, ProblemDetails>> + Send;
    /// Create a filing unit from its signed preset.
    fn provision_filing_unit(
        &self,
        ctx: &TenantCtx,
        req: ProvisionRequest,
    ) -> impl Future<Output = Result<TaxId, ProblemDetails>> + Send;
    /// Resolve a source document without persisting an event.
    fn quote(
        &self,
        ctx: &TenantCtx,
        input: &TaxContext,
    ) -> impl Future<Output = Result<Quote, ProblemDetails>> + Send;
    /// Commit the resolved posting under a caller's stable idempotency key.
    fn commit(
        &self,
        ctx: &TenantCtx,
        key: &str,
        input: &TaxContext,
        reporting_period: Option<&str>,
    ) -> impl Future<Output = Result<EventReceipt, ProblemDetails>> + Send;
    /// Reverse a posted event or propose an amendment.
    fn reverse(
        &self,
        ctx: &TenantCtx,
        key: &str,
        event_id: TaxId,
    ) -> impl Future<Output = Result<EventReceipt, ProblemDetails>> + Send;
    /// Compile and validate the period return.
    fn compile_return(
        &self,
        ctx: &TenantCtx,
        req: ReturnRequest,
    ) -> impl Future<Output = Result<ReturnReceipt, ProblemDetails>> + Send;
    /// Evaluate filing thresholds for the verified organization.
    fn evaluate_thresholds(
        &self,
        ctx: &TenantCtx,
        org: &OrgId,
        date: BusinessDate,
    ) -> impl Future<Output = Result<Vec<ThresholdEvaluation>, ProblemDetails>> + Send;
}
/// Host-provided CQRS bindings.
pub struct UniversalTaxEngine<'a> {
    /// Transactional command dispatcher.
    pub commands: &'a dyn CommandBus,
    /// Consistent reader.
    pub queries: &'a dyn SemanticQuery,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct CommitRequest {
    #[serde(flatten)]
    pub(crate) input: TaxContext,
    pub(crate) reporting_period: Option<String>,
}
fn invalid(e: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.tax.invalid_context", e.to_string()).with_status(422)
}
impl UniversalTaxEngine<'_> {
    async fn write<T: Serialize, R: DeserializeOwned>(
        &self,
        ctx: &TenantCtx,
        name: &str,
        key: &str,
        input: T,
    ) -> Result<R, ProblemDetails> {
        let cmd = CommandEnvelope {
            command_key: name.into(),
            idempotency_key: key.into(),
            payload: serde_json::to_value(input).map_err(invalid)?,
        };
        let receipt = self.commands.dispatch(ctx, cmd).await?;
        serde_json::from_value(receipt.data.get("data").cloned().unwrap_or(receipt.data))
            .map_err(invalid)
    }
    async fn read<T: Serialize, R: DeserializeOwned>(
        &self,
        ctx: &TenantCtx,
        name: &str,
        input: T,
    ) -> Result<R, ProblemDetails> {
        let req = QueryRequest {
            view_key: name.into(),
            filters: serde_json::to_value(input).map_err(invalid)?,
            limit: 1,
            cursor: None,
        };
        serde_json::from_value(self.queries.execute(ctx, req).await?.data).map_err(invalid)
    }
}
impl TaxEngine for UniversalTaxEngine<'_> {
    async fn install_pack(
        &self,
        ctx: &TenantCtx,
        req: InstallRequest,
    ) -> Result<InstallReceipt, ProblemDetails> {
        self.write(ctx, "tax.install_pack", ctx.correlation_id.as_str(), req)
            .await
    }
    async fn provision_filing_unit(
        &self,
        ctx: &TenantCtx,
        req: ProvisionRequest,
    ) -> Result<TaxId, ProblemDetails> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Created {
            aggregate_id: TaxId,
        }
        Ok(self
            .write::<_, Created>(
                ctx,
                "tax.provision_filing_unit",
                ctx.correlation_id.as_str(),
                req,
            )
            .await?
            .aggregate_id)
    }
    async fn quote(&self, ctx: &TenantCtx, input: &TaxContext) -> Result<Quote, ProblemDetails> {
        self.read(ctx, "tax.quote", input).await
    }
    async fn commit(
        &self,
        ctx: &TenantCtx,
        key: &str,
        input: &TaxContext,
        reporting_period: Option<&str>,
    ) -> Result<EventReceipt, ProblemDetails> {
        self.write(
            ctx,
            "tax.commit",
            key,
            CommitRequest {
                input: input.clone(),
                reporting_period: reporting_period.map(str::to_owned),
            },
        )
        .await
    }
    async fn reverse(
        &self,
        ctx: &TenantCtx,
        key: &str,
        event_id: TaxId,
    ) -> Result<EventReceipt, ProblemDetails> {
        self.write(ctx, "tax.reverse", key, Reverse { event_id })
            .await
    }
    async fn compile_return(
        &self,
        ctx: &TenantCtx,
        req: ReturnRequest,
    ) -> Result<ReturnReceipt, ProblemDetails> {
        self.write(ctx, "tax.compile_return", ctx.correlation_id.as_str(), req)
            .await
    }
    async fn evaluate_thresholds(
        &self,
        ctx: &TenantCtx,
        org: &OrgId,
        date: BusinessDate,
    ) -> Result<Vec<ThresholdEvaluation>, ProblemDetails> {
        if org != &ctx.org_id {
            return Err(ProblemDetails::from_code(
                "aifina.authz.access_denied",
                "cross-organization read",
            )
            .with_status(403));
        }
        self.read(ctx, "tax.evaluate_thresholds", AsOf { as_of_date: date })
            .await
    }
}
