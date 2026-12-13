# Lean, fast, CPU-friendly Cargo build environment for AiFina PASS-2 3-slot workers.
# Uses target-scoped RUSTFLAGS so native x86_64 builds use lld (--threads=4) while
# wasm32-wasip2 guest builds link cleanly via wasm-component-ld without flag errors.
# 32-core host headroom (measured loadavg 8.4-10.0 @ JOBS=4): JOBS=6 gives 3x6=18 peak
# rustc jobs under nice -n 15 while keeping link/test threads at 4 for RAM safety.
export CARGO_INCREMENTAL=0
export CARGO_PROFILE_DEV_DEBUG=0
export CARGO_PROFILE_TEST_DEBUG=0
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-4}"
export RAYON_NUM_THREADS="${RAYON_NUM_THREADS:-4}"
export RUST_TEST_THREADS="${RUST_TEST_THREADS:-4}"
unset RUSTFLAGS
export CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS="-C link-arg=-fuse-ld=lld -C link-arg=-Wl,--threads=4"
