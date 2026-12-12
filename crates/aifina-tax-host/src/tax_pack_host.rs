//! Typed country-pack calls over an already verified component.
use aifina_wasm_host::{
    HostStoreState, PluginRuntimeState, WasmHostRuntime, WorkloadClass, create_sandboxed_store,
};
use std::sync::{
    Arc,
    atomic::{AtomicU8, Ordering},
};
use std::time::{Duration, Instant};
use wasmtime::{Store, component::Component};

pub(crate) mod component_cache;

#[cfg(test)]
#[path = "tax_pack_host/tests/statutory_stream.rs"]
mod statutory_stream;
#[cfg(test)]
mod trap_mapping;

#[expect(
    missing_docs,
    reason = "The generated fields follow the canonical WIT verbatim"
)]
mod bindings {
    wasmtime::component::bindgen!({
        path:"../../contracts/wit/aifina-tax.wit",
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

/// Build the guest. Load failures before a store exists stay raw; later errors keep the store
/// so a deadline interrupt can be told apart from `HardRevoked`.
fn instantiate_guest(
    runtime: &WasmHostRuntime,
    component: &Component,
    org: &str,
    at_ms: u64,
    seed: [u8; 32],
    kill: Arc<AtomicU8>,
) -> Result<TaxPackHost, (wasmtime::Error, Option<Store<HostStoreState>>)> {
    let engine = runtime.batch_engine();
    let linker = wasmtime::component::Linker::new(engine);
    let mut store = match create_sandboxed_store(
        engine,
        WorkloadClass::BatchPack,
        org.to_owned(),
        at_ms,
        seed,
        kill,
    ) {
        Ok(store) => store,
        Err(err) => return Err((err, None)),
    };
    if let Err(err) = arm(&mut store) {
        return Err((err, Some(store)));
    }
    match bindings::CountryTaxPack::instantiate(&mut store, component, &linker) {
        Ok(guest) => Ok(TaxPackHost { guest, store }),
        Err(err) => Err((err, Some(store))),
    }
}

// Keep individual WIT calls within the existing fuel and deadline even for structured rows.
// A caller chunk remains atomic at the sink and is still limited to 2,000 rows.
const ROWS_PER_CALL: usize = 400;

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
        instantiate_guest(runtime, component, org, at_ms, seed, kill).map_err(|(err, _)| err)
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
        let at_ms = u64::try_from(now).map_err(component_failed)?;
        instantiate_guest(
            runtime,
            &component,
            org,
            at_ms,
            [0; 32],
            Arc::new(AtomicU8::new(0)),
        )
        .map_err(|(err, store)| match store {
            Some(store) => map_guest_error(err, &store),
            None => component_failed(err),
        })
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
        let parsed: serde_json::Value =
            serde_json::from_str(header).map_err(wasmtime::Error::msg)?;
        check_base_snapshot(&parsed)?;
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
                if rows.len() <= ROWS_PER_CALL {
                    return Ok((section, vec![raw.to_owned()]));
                }
                // Never normalize a duplicate key or a noncanonical amount into an accepted row.
                check_jcs(raw, &rows)?;
                let parts = rows
                    .chunks(ROWS_PER_CALL)
                    .map(|part| {
                        aifina_core::canonicalize_jcs_string(part).map_err(wasmtime::Error::msg)
                    })
                    .collect::<wasmtime::Result<_>>()?;
                Ok((section, parts))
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
        chunks: impl IntoIterator<Item = wasmtime::Result<(&'a str, Vec<String>)>>,
        mut emit: impl FnMut(&[u8]) -> wasmtime::Result<()>,
    ) -> wasmtime::Result<()> {
        let compiler = self.guest.aifina_tax_streaming().stream_compiler();
        arm(&mut self.store)?;
        let handle =
            compiler.call_constructor(&mut self.store, form, version, period, header, boxes)?;
        let result = (|| {
            for result in chunks {
                let (section, parts) = result?;
                let mut output = Vec::new();
                for chunk in parts {
                    arm(&mut self.store)?;
                    let bytes = compiler
                        .call_push_chunk(&mut self.store, handle, section, &chunk)?
                        .map_err(|e| wasmtime::Error::msg(e.detail))?;
                    if output.is_empty() {
                        output = bytes;
                    } else {
                        output.extend(bytes);
                    }
                }
                emit(&output)?;
            }
            arm(&mut self.store)?;
            emit(
                &compiler
                    .call_finish(&mut self.store, handle)?
                    .map_err(|e| wasmtime::Error::msg(e.detail))?,
            )
        })();
        arm(&mut self.store)?;
        let cleanup = handle.resource_drop(&mut self.store);
        result.and(cleanup)
    }
}
// The pure guest can require a reference for carried sections. Parse its typed ID here,
// before the compact and streaming paths diverge.
fn check_base_snapshot(header: &serde_json::Value) -> wasmtime::Result<()> {
    let input = header.get("input").unwrap_or(header);
    if let Some(id) = input.get("baseSnapshotId").filter(|v| !v.is_null()) {
        aifina_core::TaxId::parse(id.as_str().unwrap_or_default()).map_err(wasmtime::Error::msg)?;
    }
    Ok(())
}

fn check_jcs(raw: &str, value: &impl serde::Serialize) -> wasmtime::Result<()> {
    aifina_core::scan_json_strict(raw.as_bytes()).map_err(wasmtime::Error::msg)?;
    if aifina_core::canonicalize_jcs_string(value).map_err(wasmtime::Error::msg)? != raw {
        return Err(wasmtime::Error::msg(
            "declaration input must be canonical JCS",
        ));
    }
    Ok(())
}

/// Map a guest or host failure to the `aifina.tax.component_failed` problem (HTTP 422).
pub fn component_failed(e: impl ToString) -> aifina_core::ProblemDetails {
    aifina_core::ProblemDetails::from_code("aifina.tax.component_failed", e.to_string())
        .with_status(422)
}

/// Deadline `Trap::Interrupt` is retryable infrastructure after rollback. The same trap with
/// `HardRevoked` is a killed pack and must not be retried. Every other trap stays 422.
fn map_guest_error(
    err: wasmtime::Error,
    store: &Store<HostStoreState>,
) -> aifina_core::ProblemDetails {
    if err.downcast_ref::<wasmtime::Trap>() == Some(&wasmtime::Trap::Interrupt) {
        let revoked = store.data().kill_state.load(Ordering::Acquire)
            == PluginRuntimeState::HardRevoked as u8;
        if revoked {
            return aifina_core::ProblemDetails::from_code(
                "aifina.plugin.incompatible_or_parked",
                err.to_string(),
            )
            .with_status(503)
            .with_retryable(false)
            .with_hint(
                "Retry without the revoked plugin or install a patched release from RegHub.",
            );
        }
        return aifina_core::ProblemDetails::from_code("INFRA_RETRYABLE", err.to_string())
            .with_status(503)
            .with_retryable(true)
            .with_hint(
                "Transient CPU contention (INFRA_RETRYABLE). Retry with the same Idempotency-Key.",
            );
    }
    component_failed(err)
}

impl TaxPackHost {
    /// Run a period procedure and return its ledger deltas as one JCS array.
    pub fn run_period_procedure_jcs(
        &mut self,
        code: &str,
        batch: &str,
    ) -> Result<String, aifina_core::ProblemDetails> {
        let deltas = self
            .run_period_procedure(code, batch)
            .map_err(|err| map_guest_error(err, &self.store))?;
        let values=deltas.into_iter().map(|d|serde_json::json!({"entryKind":d.entry_kind,"sign":d.sign,"baseMinor":d.base_minor.to_string(),"taxMinor":d.tax_minor.to_string(),"account":d.gl_account_code,"tags":d.tags,"metadata":d.metadata_json})).collect::<Vec<_>>();
        aifina_core::canonicalize_jcs_string(&values).map_err(component_failed)
    }
    /// Compile a filing, streaming large batches within the per-export budget.
    pub fn compile_filing(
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
        let mut filing: serde_json::Value =
            serde_json::from_str(batch).map_err(component_failed)?;
        check_base_snapshot(&filing).map_err(component_failed)?;
        if filing["input"]["rows"].as_array().is_some_and(|rows| {
            rows.len() > 2000
                || (rows.len() > ROWS_PER_CALL
                    && rows.iter().any(|row| row.get("sectionCode").is_some()))
        }) {
            check_jcs(batch, &filing).map_err(component_failed)?;
            let serde_json::Value::Array(rows) = filing["input"]["rows"].take() else {
                return Err(component_failed("expected filing rows"));
            };
            let header = aifina_core::canonicalize_jcs_string(&filing).map_err(component_failed)?;
            let mut payload = Vec::new();
            self.stream_chunks(
                form,
                version,
                period,
                &header,
                &boxes,
                rows.chunks(ROWS_PER_CALL).map(|chunk| {
                    aifina_core::canonicalize_jcs_string(&chunk)
                        .map(|json| ("main", vec![json]))
                        .map_err(wasmtime::Error::msg)
                }),
                |bytes| {
                    payload.extend_from_slice(bytes);
                    Ok(())
                },
            )
            .map_err(|err| map_guest_error(err, &self.store))?;
            return Ok(payload);
        }
        let output = self
            .compile_return(form, version, period, &boxes, batch)
            .map_err(|err| map_guest_error(err, &self.store))?;
        if output.form_code != form || output.format_version != version {
            return Err(component_failed("incorrect return format"));
        }
        Ok(output.payload_bytes)
    }
}
