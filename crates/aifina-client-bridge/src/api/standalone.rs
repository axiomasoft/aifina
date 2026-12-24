use super::*;
use crate::runtime::managed_runtime;
use std::sync::atomic::Ordering;
use std::time::Duration;

fn resume_runtime() {
    let rt = managed_runtime();
    rt.shutting_down.store(false, Ordering::SeqCst);
    {
        let mut tok = rt.cancel_token.write().unwrap_or_else(|e| e.into_inner());
        if tok.is_cancelled() {
            *tok = CancellationToken::new();
        }
    }
}

pub(super) async fn initialize_local_core(
    app_data_dir: String,
    org_id: String,
    os_vault_mode: String,
    master_password: String,
    authority_seal_dir: String,
) -> Result<InitializedLocalCore, ProblemDetailsDto> {
    resume_runtime();
    let init = crate::core::LocalCoreEngine::initialize(
        &app_data_dir,
        &org_id,
        &os_vault_mode,
        zeroize::Zeroizing::new(master_password),
        &authority_seal_dir,
    )
    .await?;
    let write_mode = format!("{:?}", init.engine.write_mode());
    let mnemonic = (*init.recovery_mnemonic_24_words).clone();
    Ok(InitializedLocalCore {
        core: RustOpaque::new(AifinaLocalCore {
            engine: Arc::new(init.engine),
            shutting_down: AtomicBool::new(false),
            cancel_token: CancellationToken::new(),
            form_registry: Default::default(),
        }),
        recovery_mnemonic_24_words: mnemonic,
        canonical_db_id: init.canonical_db_id,
        seal_path: init.seal_path.to_string_lossy().into_owned(),
        write_mode,
    })
}

pub(super) async fn open_local_core(
    app_data_dir: String,
    org_id: String,
    os_vault_mode: String,
    credential: KeystoreUnlockCredential,
    authority_seal_dir: String,
) -> Result<RustOpaque<AifinaLocalCore>, ProblemDetailsDto> {
    resume_runtime();
    let engine = crate::core::LocalCoreEngine::open(
        &app_data_dir,
        &org_id,
        &os_vault_mode,
        credential,
        &authority_seal_dir,
    )
    .await?;
    Ok(RustOpaque::new(AifinaLocalCore {
        engine: Arc::new(engine),
        shutting_down: AtomicBool::new(false),
        cancel_token: CancellationToken::new(),
        form_registry: Default::default(),
    }))
}

pub(super) fn authority_write_mode(core: &RustOpaque<AifinaLocalCore>) -> String {
    match core.engine.write_mode() {
        aifina_store_sqlite::local_authority_anchor::InstanceWriteMode::ActiveWriter => {
            "ACTIVE_WRITER".to_owned()
        }
        aifina_store_sqlite::local_authority_anchor::InstanceWriteMode::ClonedInstanceReadOnly => {
            "CLONED_INSTANCE_READ_ONLY".to_owned()
        }
        aifina_store_sqlite::local_authority_anchor::InstanceWriteMode::FencedReconciliationMode => {
            "FENCED_RECONCILIATION_MODE".to_owned()
        }
    }
}

pub(super) async fn dispatch_command(
    core: &RustOpaque<AifinaLocalCore>,
    envelope: CommandEnvelopeDto,
) -> Result<CommandReceiptDto, ProblemDetailsDto> {
    if core.shutting_down.load(Ordering::Acquire) {
        return Err(ProblemDetailsDto {
            r#type: "urn:aifina:problem:runtime:shutting_down".into(),
            code: "aifina.runtime.shutting_down".into(),
            status: 503,
            title: "Core Shutting Down".into(),
            detail: "Local Rust core is flushing WAL and shutting down.".into(),
            hint: Some("Retry the command with the same Idempotency-Key after restart.".into()),
            instance: envelope.cmd_id,
            trace_id: "local".into(),
            field_errors: Vec::new(),
        });
    }
    core.engine.dispatch_command(envelope).await
}

pub(super) async fn shutdown_graceful(
    core: &RustOpaque<AifinaLocalCore>,
    timeout_ms: u32,
) -> Result<ShutdownReport, ProblemDetailsDto> {
    core.shutting_down.store(true, Ordering::SeqCst);
    core.cancel_token.cancel();

    let report = core
        .engine
        .shutdown_wal_and_close(Duration::from_millis(u64::from(timeout_ms)))
        .await?;

    Ok(report)
}
