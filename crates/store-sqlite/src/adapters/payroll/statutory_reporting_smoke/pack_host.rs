use super::*;

pub(super) struct NativeTaxHost;
impl PackHost for NativeTaxHost {
    type Runner = Self;
    fn archive(&self, req: &InstallRequest) -> Result<Archive, ProblemDetails> {
        aifina_tax_host::CountryPackHost.archive(req)
    }
    fn validate(&self, name: &str, xsd: &str, xml: &[u8]) -> Result<(), ProblemDetails> {
        validate_xml_offline(name, xsd.as_bytes(), xml).map(|_| ())
    }
    fn component(
        &self,
        module: &[u8],
        digest: &str,
        _: &str,
        _: i64,
    ) -> Result<Self, ProblemDetails> {
        (hex::encode(Sha256::digest(module)) == digest)
            .then_some(Self)
            .ok_or_else(|| {
                ProblemDetails::from_code("aifina.tax.digest_mismatch", "wasm").with_status(422)
            })
    }
}
impl CountryTaxPackRunner for NativeTaxHost {
    fn run_period_procedure(&mut self, code: &str, batch: &str) -> Result<String, ProblemDetails> {
        let ds = aifina_pack_ru_wasm::dispatch_procedure(code, batch)
            .map_err(|e| ProblemDetails::from_code(&e.code, e.detail).with_status(422))?;
        let w: Vec<Value> = ds.into_iter().map(|d| json!({"entryKind":d.entry_kind,"sign":d.sign,"baseMinor":d.base_minor.to_string(),"taxMinor":d.tax_minor.to_string(),"account":d.gl_account_code,"tags":d.tags,"metadata":d.metadata_json})).collect();
        canonicalize_jcs_string(&w).map_err(|e| {
            ProblemDetails::from_code("aifina.tax.jcs", e.to_string()).with_status(422)
        })
    }
    fn compile_return(
        &mut self,
        f: &str,
        v: &str,
        p: &str,
        b: &[(String, i64)],
        j: &str,
    ) -> Result<Vec<u8>, ProblemDetails> {
        compile_return_xml(f, v, p, b, j)
            .map_err(|e| ProblemDetails::from_code(&e.code, e.detail).with_status(422))
    }
}
