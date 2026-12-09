//! Typed country-pack calls over an already verified component.
use crate::{HostStoreState, WasmHostRuntime, WorkloadClass, create_sandboxed_store};
use std::sync::{Arc, atomic::AtomicU8};
use std::time::{Duration, Instant};
use wasmtime::{Store, component::Component};

mod component_cache;

#[expect(
    missing_docs,
    reason = "The generated fields follow the canonical WIT verbatim"
)]
mod bindings {
    wasmtime::component::bindgen!({
        path:"../../../../contracts/wit/aifina-tax.wit",
        world:"country-tax-pack",
    });
}
pub use bindings::aifina::tax::types::{LedgerDelta, ReturnOutput, TagAggregate};
/// One guest instance with an isolated batch store and per-export resource budgets.
pub struct TaxPackHost {
    guest: bindings::CountryTaxPack,
    store: Store<HostStoreState>,
}
fn arm(store: &mut Store<HostStoreState>) -> wasmtime::Result<()> {
    store.data_mut().wall_deadline = Some(Instant::now() + Duration::from_millis(15));
    store.set_epoch_deadline(1);
    store.set_fuel(50_000_000)
}
impl TaxPackHost {
    /// Instantiate the component on the batch engine with no database or ambient host imports.
    pub fn from_component(
        runtime: &WasmHostRuntime,
        component: &Component,
        org: &str,
        at_ms: u64,
        seed: [u8; 32],
        kill: Arc<AtomicU8>,
    ) -> wasmtime::Result<Self> {
        let engine = runtime.batch_engine();
        let linker = wasmtime::component::Linker::new(engine);
        let mut store = create_sandboxed_store(
            engine,
            WorkloadClass::BatchPack,
            org.to_owned(),
            at_ms,
            seed,
            kill,
        )?;
        arm(&mut store)?;
        let guest = bindings::CountryTaxPack::instantiate(&mut store, component, &linker)?;
        Ok(Self { guest, store })
    }
    /// Remaining fuel after the last export call (each export re-arms 50,000,000 fuel).
    pub fn remaining_fuel(&self) -> wasmtime::Result<u64> {
        self.store.get_fuel()
    }
    /// Run a pure procedure against one prefetched snapshot.
    pub fn run_period_procedure(
        &mut self,
        code: &str,
        batch: &str,
    ) -> wasmtime::Result<Vec<LedgerDelta>> {
        arm(&mut self.store)?;
        self.guest
            .call_run_period_procedure(&mut self.store, code, batch)?
            .map_err(|e| wasmtime::Error::msg(e.detail))
    }
    /// Compile one return and preserve the guest's output bytes.
    pub fn compile_return(
        &mut self,
        form: &str,
        version: &str,
        period: &str,
        boxes: &[TagAggregate],
        batch: &str,
    ) -> wasmtime::Result<ReturnOutput> {
        arm(&mut self.store)?;
        self.guest
            .call_compile_return(&mut self.store, form, version, period, boxes, batch)?
            .map_err(|e| wasmtime::Error::msg(e.detail))
    }
}

impl TaxPackHost {
    /// Load a digest-bound pure component into the batch engine.
    pub fn from_verified_source(
        wasm: &[u8],
        digest: &str,
        org: &str,
        now: i64,
    ) -> Result<Self, aifina_core::ProblemDetails> {
        let (runtime, component) = component_cache::load(wasm, digest)?;
        Self::from_component(
            runtime,
            &component,
            org,
            u64::try_from(now).map_err(problem)?,
            [0; 32],
            Arc::new(AtomicU8::new(0)),
        )
        .map_err(problem)
    }
    /// Stream a large return through the guest resource; reset limits before every guest entry.
    #[expect(
        clippy::too_many_arguments,
        reason = "WIT stream constructor arguments and the output sink are independent"
    )]
    pub fn stream_return<'a>(
        &mut self,
        form: &str,
        version: &str,
        period: &str,
        header: &str,
        boxes: &[TagAggregate],
        chunks: impl IntoIterator<Item = (&'a str, &'a str)>,
        emit: impl FnMut(&[u8]) -> wasmtime::Result<()>,
    ) -> wasmtime::Result<()> {
        self.stream_chunks(
            form,
            version,
            period,
            header,
            boxes,
            chunks.into_iter().map(|(section, raw)| {
                let rows: Vec<serde_json::Value> =
                    serde_json::from_str(raw).map_err(wasmtime::Error::msg)?;
                if rows.len() > 2000 {
                    return Err(wasmtime::Error::msg("chunk exceeds 2000 rows"));
                }
                Ok((section, raw.to_owned()))
            }),
            emit,
        )
    }
    #[expect(
        clippy::too_many_arguments,
        reason = "Guest constructor fields and the stream are independent inputs"
    )]
    fn stream_chunks<'a>(
        &mut self,
        form: &str,
        version: &str,
        period: &str,
        header: &str,
        boxes: &[TagAggregate],
        chunks: impl IntoIterator<Item = wasmtime::Result<(&'a str, String)>>,
        mut emit: impl FnMut(&[u8]) -> wasmtime::Result<()>,
    ) -> wasmtime::Result<()> {
        let compiler = self.guest.aifina_tax_streaming().stream_compiler();
        arm(&mut self.store)?;
        let handle =
            compiler.call_constructor(&mut self.store, form, version, period, header, boxes)?;
        let result = (|| {
            for result in chunks {
                let (section, chunk) = result?;
                arm(&mut self.store)?;
                emit(
                    &compiler
                        .call_push_chunk(&mut self.store, handle, section, &chunk)?
                        .map_err(|e| wasmtime::Error::msg(e.detail))?,
                )?;
            }
            arm(&mut self.store)?;
            emit(
                &compiler
                    .call_finish(&mut self.store, handle)?
                    .map_err(|e| wasmtime::Error::msg(e.detail))?,
            )
        })();
        arm(&mut self.store)?;
        handle.resource_drop(&mut self.store)?;
        result
    }
}
fn problem(e: impl ToString) -> aifina_core::ProblemDetails {
    aifina_core::ProblemDetails::from_code("aifina.tax.component_failed", e.to_string())
        .with_status(422)
}
impl aifina_tax::ports::CountryTaxPackRunner for TaxPackHost {
    fn run_period_procedure(
        &mut self,
        code: &str,
        batch: &str,
    ) -> Result<String, aifina_core::ProblemDetails> {
        let deltas = self.run_period_procedure(code, batch).map_err(problem)?;
        let values=deltas.into_iter().map(|d|serde_json::json!({"entryKind":d.entry_kind,"sign":d.sign,"baseMinor":d.base_minor.to_string(),"taxMinor":d.tax_minor.to_string(),"account":d.gl_account_code,"tags":d.tags,"metadata":d.metadata_json})).collect::<Vec<_>>();
        aifina_core::canonicalize_jcs_string(&values).map_err(problem)
    }
    fn compile_return(
        &mut self,
        form: &str,
        version: &str,
        period: &str,
        boxes: &[(String, i64)],
        batch: &str,
    ) -> Result<Vec<u8>, aifina_core::ProblemDetails> {
        let boxes = boxes
            .iter()
            .map(|(tag_code, total_minor)| TagAggregate {
                tag_code: tag_code.clone(),
                total_minor: *total_minor,
            })
            .collect::<Vec<_>>();
        let mut filing: serde_json::Value = serde_json::from_str(batch).map_err(problem)?;
        if let Some(input) = filing.get_mut("input")
            && input["rows"]
                .as_array()
                .is_some_and(|rows| rows.len() > 2000)
        {
            let serde_json::Value::Array(rows) = input["rows"].take() else {
                return Err(problem("expected filing rows"));
            };
            let header = aifina_core::canonicalize_jcs_string(&filing).map_err(problem)?;
            let mut payload = Vec::new();
            self.stream_chunks(
                form,
                version,
                period,
                &header,
                &boxes,
                rows.chunks(2000).map(|chunk| {
                    aifina_core::canonicalize_jcs_string(&chunk)
                        .map(|json| ("main", json))
                        .map_err(wasmtime::Error::msg)
                }),
                |bytes| {
                    payload.extend_from_slice(bytes);
                    Ok(())
                },
            )
            .map_err(problem)?;
            return Ok(payload);
        }
        let output = self
            .compile_return(form, version, period, &boxes, batch)
            .map_err(problem)?;
        if output.form_code != form || output.format_version != version {
            return Err(problem("incorrect return format"));
        }
        Ok(output.payload_bytes)
    }
}

/// Production adapters for verified pack data, worker-validated schemas and batch computations.
pub struct CountryPackHost;
impl aifina_tax::adapters::dispatch::PackHost for CountryPackHost {
    type Runner = TaxPackHost;
    fn archive(
        &self,
        req: &aifina_tax::adapters::dispatch::InstallRequest,
    ) -> Result<aifina_tax::domain::pack::Archive, aifina_core::ProblemDetails> {
        let aifina_parser_sandbox::atcp_archive::DecodedPack {
            bytes,
            archive,
            module,
        } = aifina_parser_sandbox::atcp_archive::decode_archive(
            &req.archive,
            req.module.as_deref(),
        )?;
        if let Some(module) = &module {
            crate::validate_wasm_policy(module, 16 << 20, true).map_err(problem)?;
        }
        Ok(aifina_tax::domain::pack::Archive {
            bytes,
            manifest: archive.manifest,
            signature: archive.signature,
            files: archive.files,
            module,
        })
    }
    fn validate(
        &self,
        name: &str,
        xsd: &str,
        xml: &[u8],
    ) -> Result<(), aifina_core::ProblemDetails> {
        aifina_parser_sandbox::atcp_archive::validate_schema(name, xsd, xml)
    }
    fn component(
        &self,
        module: &[u8],
        digest: &str,
        org: &str,
        now: i64,
    ) -> Result<TaxPackHost, aifina_core::ProblemDetails> {
        TaxPackHost::from_verified_source(module, digest, org, now)
    }
}
