/// Cross-platform Dart Native Assets C11 FFI and Axum Sidecar adapters for [RustComputePort].
library aifina_rust_bridge;

export 'src/ffi_bindings.dart'
    show
        AifinaRsBuffer,
        AifinaRsOpCode,
        AifinaRsSlice,
        AifinaRsStatus,
        AifinaRsXlsxWriter,
        aifinaFfiAssetId,
        decodeHex,
        encodeHex,
        mapAifinaStatusToFailure;
export 'src/ffi_rust_compute_adapter.dart' show FfiRustComputeAdapter;
export 'src/ffi_worker_pool.dart' show FfiWorkerPool, PooledFfiWorker;
export 'src/rust_compute_config.dart'
    show
        RustComputeAdapterConfig,
        RustComputeCryptoConfig,
        TypstTemplateEntry,
        decodeThreeGateReconReportFromArrowIpc,
        encodeCadesEvidenceEnvelopeJcs,
        encodeCanonicalJcs,
        encodeCanonicalJcsUtf8,
        encodeMchdSignatureEnvelopeJcs;
export 'src/sidecar_rust_compute_adapter.dart'
    show
        LoopbackTcpTransport,
        SidecarRustComputeAdapter,
        SidecarTransport,
        UnixDomainSocketTransport;
