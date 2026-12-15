use super::{LocalCoreEngine, problem_from_core};
use crate::api::ProblemDetailsDto;
use aifina_core::{CommandReceiptId, canonicalize_jcs_string};
impl LocalCoreEngine {
    pub(super) async fn persona_screen(
        &self,
        schema_id: &str,
    ) -> Result<Option<String>, ProblemDetailsDto> {
        let (key, term) = schema_id.split_once('?').unwrap_or((schema_id, ""));
        if key == "onboarding.profile" {
            return canonicalize_jcs_string(
                &super::onboarding::profile().map_err(problem_from_core)?,
            )
            .map(Some)
            .map_err(crate::grid_session::invalid);
        }
        if key == "studio.shell" {
            use aifina_studio::adapters::persona::destination;
            return canonicalize_jcs_string(&serde_json::json!({"active":destination("owner"),
                "destinations":[destination("owner"),destination("chief_accountant")]}))
            .map(Some)
            .map_err(crate::grid_session::invalid);
        }
        if matches!(
            key,
            "analytics.month_close_copilot"
                | "analytics.cfo_whatif"
                | "studio.owner_cockpit"
                | "studio.chief_workbench"
                | "studio.palette"
                | "studio.journal"
        ) {
            let ctx = self.local_tenant_context(CommandReceiptId::generate())?;
            let today = jiff::Timestamp::now()
                .to_zoned(jiff::tz::TimeZone::UTC)
                .date();
            let day = aifina_core::BusinessDate::parse(&today.to_string())
                .map_err(crate::grid_session::invalid)?;
            let result = aifina_studio::adapters::persona::resolve(
                &crate::adapters::NativeSemanticQuery(self.host.clone()),
                &ctx,
                key,
                term,
                day,
                |_| ctx.active_role_id == "standalone_owner",
            )
            .await
            .map_err(problem_from_core)?;
            if matches!(key, "studio.owner_cockpit" | "studio.chief_workbench") {
                let profile = super::onboarding::profile().map_err(problem_from_core)?;
                let words: Vec<String> = serde_json::from_value(profile["lexicalMap"].clone())
                    .map_err(crate::grid_session::invalid)?;
                result
                    .check_ux(
                        if key == "studio.owner_cockpit" {
                            "owner"
                        } else {
                            "chief_accountant"
                        },
                        &words,
                    )
                    .map_err(problem_from_core)?;
            }
            return canonicalize_jcs_string(&result)
                .map(Some)
                .map_err(crate::grid_session::invalid);
        }
        Ok(None)
    }
}
