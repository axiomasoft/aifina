//! Scope a short-lived claim check to the authenticated session and live read ability.
use super::super::claim_check::{ClaimCheck, ClaimCheckUri};
use super::*;
pub(super) const PREFIX: &str = "mcp://aifina/exports/app/";
impl Call<'_> {
    pub(super) async fn export(&self, rows: &[Value], ability: &str) -> Result<String> {
        self.permit("report.export.download")?;
        let bytes = canonicalize_jcs_bytes(rows).map_err(invalid)?;
        let key = jcs_sha256_hex(rows).map_err(invalid)?;
        let put = self
            .host
            .custody
            .put_immutable_blob(&self.ctx.org_id, &bytes, "application/json", &key)
            .await?;
        let claim = ClaimCheck::try_from(put).map_err(invalid)?;
        let scope = runtime::scope(self.ctx, ability)?;
        let expires = self.now.checked_add(300).ok_or_else(federation::denied)?;
        let payload =
            canonicalize_jcs_bytes(&(scope, ability, expires, claim.uri, claim.size_bytes))
                .map_err(invalid)?;
        Ok(format!(
            "{PREFIX}{}",
            self.host.authz.app.codec()?.seal(&payload)
        ))
    }
    pub(super) fn resource(&self, uri: &str) -> Result<Value> {
        let sealed = uri.strip_prefix(PREFIX).ok_or_else(federation::denied)?;
        let (scope, ability, expires, address, size): (String, String, i64, ClaimCheckUri, u64) =
            self.host
                .authz
                .app
                .codec()?
                .open_json(sealed)
                .map_err(|_| federation::denied())?;
        if self.now >= expires || scope != runtime::scope(self.ctx, &ability)? {
            return Err(federation::denied());
        }
        self.permit(&ability)?;
        self.permit("report.export.download")?;
        let text = aifina_core::canonicalize_jcs_string(&ClaimCheck {
            uri: address,
            size_bytes: size,
        })
        .map_err(invalid)?;
        Ok(json!({"contents":[{"uri":uri,"mimeType":"application/json","text":text}]}))
    }
}
