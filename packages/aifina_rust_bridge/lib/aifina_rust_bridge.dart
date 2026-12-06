/// Native Assets C11 FFI and Axum 0.8 Sidecar adapters for `RustComputePort`.
library;

export 'src/ffi_bindings.dart'
    show
        AifinaRsBuffer,
        AifinaRsOpCode,
        AifinaRsSlice,
        AifinaRsStatus,
        AifinaRsXlsxWriter,
        aifinaFfiAssetId,
        mapAifinaStatusToFailure;
export 'src/ffi_rust_compute_adapter.dart' show FfiRustComputeAdapter;
export 'src/sidecar_rust_compute_adapter.dart'
    show
        LoopbackTcpTransport,
        SidecarRustComputeAdapter,
        SidecarTransport,
        UnixDomainSocketTransport;
