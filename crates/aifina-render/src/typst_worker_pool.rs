//! Bounded Typst render worker pool with hard timeouts against infinite template loops.
//!
//! Compiles templates inside isolated [`crate::AifinaTypstWorld`] instances (zero FS, zero
//! network, zero external packages, data strictly via `json("/__data/request.json")` by default).
//! If a malicious or buggy template loops indefinitely, the caller fails closed with
//! [`RenderError::TypstTimeout`] on the hard deadline, the runaway worker is quarantined under
//! a strict ceiling, and healthy requests continue executing on fresh worker slots.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use typst::pdf::AttachedFileRelationship;

use crate::RenderError;
use crate::pdfa_compiler::{RenderTypstPdfaRequest, RenderedPdfaArtifact, compile_with_mode};
use crate::typst_world::DataInjectionMode;

/// Configuration for [`TypstWorkerPool`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TypstWorkerPoolConfig {
    /// Maximum concurrent render workers (`1..=32`).
    pub max_workers: usize,
    /// Hard wall-clock timeout enforced per compilation request.
    pub hard_timeout: Duration,
    /// Maximum quarantined runaway workers tolerated before rejecting new jobs.
    pub max_quarantined_workers: usize,
    /// Request data injection policy (defaults to strict `json("/__data/request.json")` only).
    pub data_mode: DataInjectionMode,
}

impl Default for TypstWorkerPoolConfig {
    fn default() -> Self {
        Self {
            max_workers: 4,
            hard_timeout: Duration::from_secs(5),
            max_quarantined_workers: 8,
            data_mode: DataInjectionMode::StrictJsonVirtualFile,
        }
    }
}

/// Live telemetry snapshot of a [`TypstWorkerPool`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TypstWorkerPoolStats {
    /// Configured concurrency ceiling.
    pub max_workers: usize,
    /// Idle reusable worker threads parked in the pool.
    pub idle_workers: usize,
    /// Workers currently compiling requests.
    pub active_workers: usize,
    /// Timed-out workers currently quarantined until they exit.
    pub quarantined_workers: usize,
}

struct WorkerJob {
    request: RenderTypstPdfaRequest,
    mode: DataInjectionMode,
    reply: mpsc::Sender<Result<RenderedPdfaArtifact, RenderError>>,
    quarantined_flag: Arc<Mutex<bool>>,
    quarantined_counter: Arc<AtomicUsize>,
}

struct WorkerHandle {
    tx: mpsc::Sender<WorkerJob>,
    join: Option<JoinHandle<()>>,
}

impl WorkerHandle {
    fn spawn() -> Result<Self, RenderError> {
        let (tx, rx) = mpsc::channel::<WorkerJob>();
        let join = thread::Builder::new()
            .name("aifina-typst-worker".to_owned())
            .spawn(move || {
                while let Ok(job) = rx.recv() {
                    let result = compile_with_mode(
                        &job.request,
                        AttachedFileRelationship::Alternative,
                        job.mode,
                    );
                    let _ = job.reply.send(result);
                    if let Ok(flag) = job.quarantined_flag.lock()
                        && *flag
                    {
                        job.quarantined_counter.fetch_sub(1, Ordering::AcqRel);
                        break;
                    }
                }
            })
            .map_err(|err| {
                RenderError::TypstPoolExhausted(format!("failed to spawn typst worker: {err}"))
            })?;
        Ok(Self {
            tx,
            join: Some(join),
        })
    }

    fn shutdown(mut self) {
        drop(self.tx);
        if let Some(handle) = self.join.take() {
            let _ = handle.join();
        }
    }
}

struct PoolState {
    idle: Vec<WorkerHandle>,
    active: usize,
    shutdown: bool,
}

/// Hardened worker pool executing sandboxed Typst compilations with hard deadlines.
pub struct TypstWorkerPool {
    config: TypstWorkerPoolConfig,
    state: Mutex<PoolState>,
    slot_available: Condvar,
    quarantined: Arc<AtomicUsize>,
}

impl TypstWorkerPool {
    /// Creates a new bounded [`TypstWorkerPool`].
    pub fn new(config: TypstWorkerPoolConfig) -> Result<Self, RenderError> {
        if config.max_workers == 0 || config.max_workers > 32 {
            return Err(RenderError::TypstPoolExhausted(
                "max_workers must be within 1..=32".to_owned(),
            ));
        }
        if config.hard_timeout.is_zero() {
            return Err(RenderError::TypstPoolExhausted(
                "hard_timeout must be strictly positive".to_owned(),
            ));
        }
        Ok(Self {
            config,
            state: Mutex::new(PoolState {
                idle: Vec::with_capacity(config.max_workers),
                active: 0,
                shutdown: false,
            }),
            slot_available: Condvar::new(),
            quarantined: Arc::new(AtomicUsize::new(0)),
        })
    }

    /// Returns a point-in-time snapshot of worker pool counters.
    #[must_use]
    pub fn stats(&self) -> TypstWorkerPoolStats {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        TypstWorkerPoolStats {
            max_workers: self.config.max_workers,
            idle_workers: guard.idle.len(),
            active_workers: guard.active,
            quarantined_workers: self.quarantined.load(Ordering::Acquire),
        }
    }

    /// Compiles a PDF/A artifact using the pool's configured hard timeout and data mode.
    pub fn compile_pdfa(
        &self,
        request: RenderTypstPdfaRequest,
    ) -> Result<RenderedPdfaArtifact, RenderError> {
        self.compile_pdfa_with_timeout(request, self.config.hard_timeout)
    }

    /// Compiles a PDF/A artifact with an explicit hard timeout capped at the pool ceiling.
    pub fn compile_pdfa_with_timeout(
        &self,
        request: RenderTypstPdfaRequest,
        timeout: Duration,
    ) -> Result<RenderedPdfaArtifact, RenderError> {
        if timeout.is_zero() {
            return Err(RenderError::TypstTimeout { timeout_ms: 0 });
        }
        let effective_timeout = timeout.min(self.config.hard_timeout);
        let timeout_ms = u64::try_from(effective_timeout.as_millis()).unwrap_or(u64::MAX);
        let deadline = Instant::now() + effective_timeout;

        if self.quarantined.load(Ordering::Acquire) >= self.config.max_quarantined_workers {
            return Err(RenderError::TypstPoolExhausted(
                "typst worker pool quarantine ceiling reached".to_owned(),
            ));
        }

        let worker = self.acquire_worker(deadline, timeout_ms)?;
        let (reply_tx, reply_rx) = mpsc::channel();
        let quarantined_flag = Arc::new(Mutex::new(false));
        let job = WorkerJob {
            request,
            mode: self.config.data_mode,
            reply: reply_tx,
            quarantined_flag: Arc::clone(&quarantined_flag),
            quarantined_counter: Arc::clone(&self.quarantined),
        };

        if worker.tx.send(job).is_err() {
            self.release_slot(None);
            return Err(RenderError::TypstCompileFailed(
                "typst worker channel closed".to_owned(),
            ));
        }

        let remaining = deadline.saturating_duration_since(Instant::now());
        match reply_rx.recv_timeout(remaining) {
            Ok(result) => {
                self.release_slot(Some(worker));
                result
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                // Quarantine the runaway worker without blocking the caller; if it finishes later
                // it decrements the counter and exits cleanly.
                let mut should_quarantine = false;
                if let Ok(mut flag) = quarantined_flag.lock() {
                    *flag = true;
                    should_quarantine = true;
                }
                if should_quarantine {
                    self.quarantined.fetch_add(1, Ordering::AcqRel);
                }
                // Detach worker handle (do not join hung thread) and free the concurrency slot.
                let mut detached = worker;
                detached.join = None;
                drop(detached);
                self.release_slot(None);
                Err(RenderError::TypstTimeout { timeout_ms })
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                self.release_slot(None);
                Err(RenderError::TypstCompileFailed(
                    "typst worker terminated unexpectedly".to_owned(),
                ))
            }
        }
    }

    fn acquire_worker(
        &self,
        deadline: Instant,
        timeout_ms: u64,
    ) -> Result<WorkerHandle, RenderError> {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if guard.shutdown {
                return Err(RenderError::TypstPoolExhausted(
                    "typst worker pool is shut down".to_owned(),
                ));
            }
            if guard.active < self.config.max_workers {
                guard.active += 1;
                if let Some(worker) = guard.idle.pop() {
                    return Ok(worker);
                }
                drop(guard);
                match WorkerHandle::spawn() {
                    Ok(worker) => return Ok(worker),
                    Err(err) => {
                        self.release_slot(None);
                        return Err(err);
                    }
                }
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(RenderError::TypstTimeout { timeout_ms });
            }
            let (next_guard, wait_res) = self
                .slot_available
                .wait_timeout(guard, remaining)
                .unwrap_or_else(|e| e.into_inner());
            guard = next_guard;
            if wait_res.timed_out() && guard.active >= self.config.max_workers {
                return Err(RenderError::TypstTimeout { timeout_ms });
            }
        }
    }

    fn release_slot(&self, healthy_worker: Option<WorkerHandle>) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.active = guard.active.saturating_sub(1);
        if let Some(worker) = healthy_worker {
            if !guard.shutdown && guard.idle.len() < self.config.max_workers {
                guard.idle.push(worker);
            } else {
                drop(guard);
                worker.shutdown();
                self.slot_available.notify_one();
                return;
            }
        }
        self.slot_available.notify_one();
    }
}

impl Drop for TypstWorkerPool {
    fn drop(&mut self) {
        let workers = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.shutdown = true;
            self.slot_available.notify_all();
            std::mem::take(&mut guard.idle)
        };
        for worker in workers {
            worker.shutdown();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::time::{Duration, Instant};

    use super::*;
    use crate::pdfa_compiler::{PdfaProfile, TypstTemplateBundle};
    use crate::signature_guard::{DocKind, StampMode};
    use crate::typst_world::REQUEST_DATA_VIRTUAL_PATH;

    fn make_req(main_typ: &str, inputs_jcs: &[u8]) -> RenderTypstPdfaRequest {
        RenderTypstPdfaRequest {
            doc_id: "doc_01J000000000000000000001".to_owned(),
            revision: 1,
            doc_kind: DocKind::Act,
            stamp_mode: StampMode::None,
            profile: PdfaProfile::Pdfa2uArchival,
            template_bundle: TypstTemplateBundle {
                main_typ: main_typ.to_owned(),
                virtual_files: BTreeMap::new(),
                custom_fonts: None,
            },
            inputs_jcs: inputs_jcs.to_vec(),
            embedded_xml_win1251: None,
        }
    }

    #[test]
    fn strict_pool_injects_only_request_json_and_blocks_sandbox_escapes() -> Result<(), RenderError>
    {
        let pool = TypstWorkerPool::new(TypstWorkerPoolConfig {
            max_workers: 2,
            hard_timeout: Duration::from_secs(5),
            max_quarantined_workers: 4,
            data_mode: DataInjectionMode::StrictJsonVirtualFile,
        })?;

        let payload = br#"{"amount_minor":"1250050","currency":"USD","doc_no":"INV-100"}"#;
        let strict_tpl = r#"
#set text(font: "Liberation Sans", size: 10pt)
#let req = json("/__data/request.json")
#assert(sys.inputs.len() == 0)
= Document #req.doc_no
Amount: #req.amount_minor #req.currency
"#;
        let first = pool.compile_pdfa(make_req(strict_tpl, payload))?;
        let second = pool.compile_pdfa(make_req(strict_tpl, payload))?;
        assert_eq!(first.blake3_hex, second.blake3_hex);
        assert_eq!(first.page_count, 1);

        // External packages, host FS, traversal, and overwriting /__data/request.json must fail closed.
        for evil in [
            r#"#import "@preview/example:0.1.0": *"#,
            r#"#read("/etc/passwd")"#,
            r#"#read("../../Cargo.toml")"#,
        ] {
            let err = pool.compile_pdfa(make_req(evil, payload));
            assert!(
                matches!(err, Err(RenderError::SandboxAccessDenied(_))),
                "expected SandboxAccessDenied for `{evil}`, got {err:?}"
            );
        }

        let mut spoof = make_req(strict_tpl, payload);
        spoof
            .template_bundle
            .virtual_files
            .insert(REQUEST_DATA_VIRTUAL_PATH.to_owned(), b"{}".to_vec());
        assert!(matches!(
            pool.compile_pdfa(spoof),
            Err(RenderError::SandboxAccessDenied(_))
        ));

        // Floating-point JSON numbers are rejected in strict mode.
        let float_err = pool.compile_pdfa(make_req(strict_tpl, br#"{"amount": 12.34}"#));
        assert!(matches!(float_err, Err(RenderError::InvalidJcsInput(_))));
        Ok(())
    }

    #[test]
    fn hard_timeout_stops_infinite_loop_and_pool_recovers() -> Result<(), RenderError> {
        let pool = TypstWorkerPool::new(TypstWorkerPoolConfig {
            max_workers: 1,
            hard_timeout: Duration::from_secs(5),
            max_quarantined_workers: 4,
            data_mode: DataInjectionMode::StrictJsonVirtualFile,
        })?;

        // Nested layout/compute loop that runs far longer than the 25ms hard timeout.
        let slow_tpl = r#"
#let acc = 0
#for i in range(5000) {
  for j in range(5000) {
    acc = acc + 1
  }
}
#acc
"#;
        let started = Instant::now();
        let err = pool.compile_pdfa_with_timeout(
            make_req(slow_tpl, br#"{"ok":true}"#),
            Duration::from_millis(25),
        );
        let elapsed = started.elapsed();
        assert!(
            matches!(err, Err(RenderError::TypstTimeout { timeout_ms: 25 })),
            "expected TypstTimeout, got {err:?}"
        );
        assert!(
            elapsed < Duration::from_secs(2),
            "hard timeout took too long: {elapsed:?}"
        );

        // A valid render immediately succeeds on a replacement worker slot.
        let ok_tpl = r#"
#set text(font: "Liberation Sans", size: 10pt)
#let req = json("/__data/request.json")
Recovered: #req.tag
"#;
        let artifact = pool.compile_pdfa(make_req(ok_tpl, br#"{"tag":"healthy"}"#))?;
        assert_eq!(artifact.page_count, 1);
        Ok(())
    }
}
