use super::*;
use aifina_ports::{CustodyBlobRef, FileCustodyPort};
use serde_json::json;

/// Immutable accounting evidence bound to the committed checkpoint.
pub struct Certificate {
    pub(super) run: PrefixedUlid,
    pub(super) evidence: String,
}
impl Certificate {
    /// Render exactly the evidence stored as canonical JSON.
    pub fn artifacts(&self) -> Result<[(&'static str, Vec<u8>); 2], ProblemDetails> {
        let row = serde_json::from_str(&self.evidence).map_err(failure)?;
        let pdf = aifina_render::skd_pivot_xlsx::render_report(
            "Opening reconciliation",
            self.run.as_str(),
            &[row],
            true,
        )
        .map_err(failure)?;
        Ok([
            ("application/json", self.evidence.as_bytes().to_vec()),
            ("application/pdf", pdf),
        ])
    }
    /// Retain the report and its rendered counterpart in organization custody.
    pub async fn retain(
        &self,
        ctx: &TenantCtx,
        cas: &dyn FileCustodyPort,
    ) -> Result<Vec<CustodyBlobRef>, ProblemDetails> {
        let mut refs = vec![];
        for (mime, bytes) in self.artifacts()? {
            refs.push(
                cas.put_immutable_blob(&ctx.org_id, &bytes, mime, self.run.as_str())
                    .await?
                    .blob_ref,
            );
        }
        Ok(refs)
    }
    /// Bind both immutable artifacts and advance the run checkpoint.
    pub async fn finish(
        &self,
        db: &mut impl TaxStorePort,
        ctx: &TenantCtx,
        refs: &[CustodyBlobRef],
    ) -> Result<String, ProblemDetails> {
        let [jcs, pdf] = refs else {
            return Err(failure("certificate artifacts missing"));
        };
        let report=canonicalize_jcs_string(&json!({"aggregateId":self.run,"evidence":serde_json::from_str::<serde_json::Value>(&self.evidence).map_err(failure)?,"jcs":jcs,"pdf":pdf})).map_err(failure)?;
        let mut args = scoped(ctx, &self.run);
        args.push(report.clone().into());
        let evidence: serde_json::Value = serde_json::from_str(&self.evidence).map_err(failure)?;
        args.push(
            if evidence["gates"]["passed"] == true {
                "RECONCILED"
            } else {
                "BLOCKED"
            }
            .into(),
        );
        if db.execute("UPDATE imp_migration_run SET status=$5,report_jcs=$4 WHERE tenant_id=$1 AND org_id=$2 AND id=$3 AND status='MAPPED'",args).await?!=1{return Err(conflict("opening checkpoint moved"))}
        Ok(report)
    }
}
