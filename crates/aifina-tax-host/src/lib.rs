//! Production `aifina-tax` pack adapters over the WASM component host and the parser sandbox.
pub mod atcp_archive;
pub mod localization_pack_host;
pub mod tax_pack_host;

use aifina_core::ProblemDetails;
use aifina_tax::adapters::dispatch::{InstallRequest, PackHost};
use aifina_tax::domain::pack::Archive;
use aifina_tax::ports::CountryTaxPackRunner;
pub use tax_pack_host::{LedgerDelta, ReturnOutput, TagAggregate, TaxPackHost, component_failed};

/// A verified country-pack component serving the tax runner port.
pub struct TaxPackRunner(TaxPackHost);

impl CountryTaxPackRunner for TaxPackRunner {
    fn run_period_procedure(&mut self, code: &str, batch: &str) -> Result<String, ProblemDetails> {
        self.0.run_period_procedure_jcs(code, batch)
    }
    fn compile_return(
        &mut self,
        form: &str,
        version: &str,
        period: &str,
        boxes: &[(String, i64)],
        batch: &str,
    ) -> Result<Vec<u8>, ProblemDetails> {
        self.0.compile_filing(form, version, period, boxes, batch)
    }
}

/// Production adapters for verified pack data, worker-validated schemas and batch computations.
pub struct CountryPackHost;

impl PackHost for CountryPackHost {
    type Runner = TaxPackRunner;
    fn archive(&self, req: &InstallRequest) -> Result<Archive, ProblemDetails> {
        let crate::atcp_archive::DecodedPack {
            bytes,
            archive,
            module,
        } = crate::atcp_archive::decode_archive(&req.archive, req.module.as_deref())?;
        if let Some(module) = &module {
            aifina_wasm_host::validate_wasm_policy(module, 16 << 20, true)
                .map_err(component_failed)?;
        }
        Ok(Archive {
            bytes,
            manifest: archive.manifest,
            signature: archive.signature,
            files: archive.files,
            module,
        })
    }
    fn validate(&self, name: &str, xsd: &str, xml: &[u8]) -> Result<(), ProblemDetails> {
        crate::atcp_archive::validate_schema(name, xsd, xml)
    }
    fn component(
        &self,
        module: &[u8],
        digest: &str,
        org: &str,
        now: i64,
    ) -> Result<TaxPackRunner, ProblemDetails> {
        TaxPackHost::from_verified_source(module, digest, org, now).map(TaxPackRunner)
    }
}
