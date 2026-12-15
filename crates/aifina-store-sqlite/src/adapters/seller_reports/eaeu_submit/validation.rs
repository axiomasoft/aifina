//! One installed policy per filing. Every package runs in a fresh worker.
use super::EaeuCompliancePolicy;
use aifina_core::ProblemDetails;
use aifina_parser_sandbox::SandboxedParserHost;
use aifina_ports::{XsdValidationReport, XsdValidator};
use std::path::PathBuf;

pub(super) struct FilingValidator<'a> {
    policy: &'a EaeuCompliancePolicy,
    host: SandboxedParserHost,
}

impl<'a> FilingValidator<'a> {
    pub(super) fn new(
        policy: &'a EaeuCompliancePolicy,
        worker: Option<PathBuf>,
    ) -> Result<Self, ProblemDetails> {
        let path = worker.ok_or_else(|| {
            ProblemDetails::from_code(
                "aifina.parser.worker_unavailable",
                "StatForm validation worker unavailable",
            )
            .with_status(503)
        })?;
        Ok(Self {
            policy,
            host: SandboxedParserHost::new(path, None),
        })
    }
}

impl XsdValidator for FilingValidator<'_> {
    fn validate(&self, xml: &[u8], id: &str) -> Result<XsdValidationReport, ProblemDetails> {
        if id != self.policy.statform_schema_id {
            return Err(ProblemDetails::from_code(
                "aifina.parser.xsd_invalid",
                "Unexpected StatForm schema",
            )
            .with_status(422));
        }
        self.host
            .validate_xml_inline_xsd(xml, id, &self.policy.statform_xsd)
            .map_err(|e| {
                if [
                    "aifina.parser.doctype_forbidden",
                    "aifina.parser.xsd_invalid",
                ]
                .iter()
                .any(|code| aifina_core::is_problem_code(&e.code, code))
                {
                    e.with_status(422)
                } else {
                    e
                }
            })
    }
}
