//! Two-stage Linux `seccomp-bpf` allowlist (`seccompiler 0.5`, 100% safe Rust).
//!
//! - **Stage 1** (`build_stage1_bpf_bytes`): passed to `bwrap --seccomp <fd>` BEFORE `execve`.
//!   Allows dynamic linker (`execve`, `PROT_EXEC`, `prctl`, `seccomp`, `prlimit64`) while
//!   immediately killing (`SECCOMP_RET_KILL_PROCESS`) on `socket`, `connect`, `fork`, `clone`,
//!   `io_uring_setup`, `ptrace`.
//! - **Stage 2** (`apply_stage2_seccomp`): installed by the single-threaded worker AFTER
//!   `setrlimit` and BEFORE reading `stdin`. Tightens the stacked filter to disallow `execve`,
//!   `PROT_EXEC`, `O_WRONLY`/`O_RDWR`/`O_CREAT`, and process/network syscalls.

#[cfg(target_os = "linux")]
use std::collections::BTreeMap;

#[cfg(target_os = "linux")]
use seccompiler::{
    BpfProgram, SeccompAction, SeccompCmpArgLen, SeccompCmpOp, SeccompCondition, SeccompFilter,
    SeccompRule, TargetArch,
};

/// Returns the current Linux `TargetArch` supported by `seccompiler`.
#[cfg(target_os = "linux")]
fn current_target_arch() -> Result<TargetArch, String> {
    #[cfg(target_arch = "x86_64")]
    {
        Ok(TargetArch::x86_64)
    }
    #[cfg(target_arch = "aarch64")]
    {
        Ok(TargetArch::aarch64)
    }
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    {
        Err("unsupported Linux architecture for seccomp-bpf".to_owned())
    }
}

#[cfg(target_os = "linux")]
fn no_prot_exec_rules(prot_arg_idx: u8) -> Result<Vec<SeccompRule>, String> {
    let prot_exec = u64::try_from(libc::PROT_EXEC).map_err(|_| "PROT_EXEC conversion")?;
    let cond = SeccompCondition::new(
        prot_arg_idx,
        SeccompCmpArgLen::Dword,
        SeccompCmpOp::MaskedEq(prot_exec),
        0,
    )
    .map_err(|e| format!("seccomp condition error: {e}"))?;
    let rule = SeccompRule::new(vec![cond]).map_err(|e| format!("seccomp rule error: {e}"))?;
    Ok(vec![rule])
}

#[cfg(target_os = "linux")]
fn rdonly_openat_rules() -> Result<Vec<SeccompRule>, String> {
    let write_mask = u64::try_from(libc::O_WRONLY | libc::O_RDWR | libc::O_CREAT | libc::O_TRUNC)
        .map_err(|_| "openat flags mask conversion")?;
    // openat(dirfd=0, pathname=1, flags=2, mode=3)
    let cond = SeccompCondition::new(
        2,
        SeccompCmpArgLen::Dword,
        SeccompCmpOp::MaskedEq(write_mask),
        0,
    )
    .map_err(|e| format!("openat condition error: {e}"))?;
    let rule = SeccompRule::new(vec![cond]).map_err(|e| format!("openat rule error: {e}"))?;
    Ok(vec![rule])
}

/// Compiles the Stage-2 worker `seccomp-bpf` allowlist (`SECCOMP_RET_KILL_PROCESS` default).
#[cfg(target_os = "linux")]
pub fn build_stage2_program() -> Result<BpfProgram, String> {
    let mut rules: BTreeMap<i64, Vec<SeccompRule>> = BTreeMap::new();

    // Unconditionally allowed pure-I/O, memory, and exit syscalls.
    let allowed: &[i64] = &[
        libc::SYS_read,
        libc::SYS_write,
        libc::SYS_readv,
        libc::SYS_writev,
        libc::SYS_close,
        libc::SYS_fstat,
        libc::SYS_newfstatat,
        libc::SYS_statx,
        libc::SYS_lseek,
        libc::SYS_brk,
        libc::SYS_mremap,
        libc::SYS_madvise,
        libc::SYS_munmap,
        libc::SYS_futex,
        libc::SYS_rt_sigreturn,
        libc::SYS_rt_sigprocmask,
        libc::SYS_sigaltstack,
        libc::SYS_clock_gettime,
        libc::SYS_getrandom,
        libc::SYS_getpid,
        libc::SYS_gettid,
        libc::SYS_tgkill,
        libc::SYS_exit,
        libc::SYS_exit_group,
    ];
    for &nr in allowed {
        rules.insert(nr, vec![]);
    }

    // mmap(addr=0, len=1, prot=2, ...) and mprotect(addr=0, len=1, prot=2) without PROT_EXEC.
    rules.insert(libc::SYS_mmap, no_prot_exec_rules(2)?);
    rules.insert(libc::SYS_mprotect, no_prot_exec_rules(2)?);
    // openat strictly O_RDONLY (zero O_WRONLY/O_RDWR/O_CREAT/O_TRUNC).
    rules.insert(libc::SYS_openat, rdonly_openat_rules()?);

    let filter = SeccompFilter::new(
        rules,
        SeccompAction::KillProcess,
        SeccompAction::Allow,
        current_target_arch()?,
    )
    .map_err(|e| format!("failed to construct stage-2 seccomp filter: {e}"))?;

    BpfProgram::try_from(filter).map_err(|e| format!("failed to compile stage-2 BPF: {e}"))
}

/// Compiles the Stage-1 `bwrap --seccomp` pre-`execve` allowlist (permits dynamic loader startup
/// and `seccomp`/`prlimit64`, while killing `socket`/`fork`/`clone`/`io_uring`/`ptrace`).
#[cfg(target_os = "linux")]
pub fn build_stage1_bpf_bytes() -> Result<Vec<u8>, String> {
    let mut rules: BTreeMap<i64, Vec<SeccompRule>> = BTreeMap::new();

    let allowed: &[i64] = &[
        libc::SYS_execve,
        libc::SYS_read,
        libc::SYS_write,
        libc::SYS_readv,
        libc::SYS_writev,
        libc::SYS_pread64,
        libc::SYS_close,
        libc::SYS_fstat,
        libc::SYS_newfstatat,
        libc::SYS_statx,
        libc::SYS_lseek,
        libc::SYS_brk,
        libc::SYS_mmap,
        libc::SYS_mprotect,
        libc::SYS_mremap,
        libc::SYS_madvise,
        libc::SYS_munmap,
        libc::SYS_openat,
        libc::SYS_fcntl,
        libc::SYS_access,
        libc::SYS_faccessat,
        libc::SYS_faccessat2,
        libc::SYS_readlink,
        libc::SYS_readlinkat,
        libc::SYS_getdents64,
        libc::SYS_futex,
        libc::SYS_rt_sigreturn,
        libc::SYS_rt_sigprocmask,
        libc::SYS_rt_sigaction,
        libc::SYS_sigaltstack,
        libc::SYS_clock_gettime,
        libc::SYS_getrandom,
        libc::SYS_prctl,
        libc::SYS_seccomp,
        libc::SYS_prlimit64,
        libc::SYS_setrlimit,
        libc::SYS_getrlimit,
        libc::SYS_set_tid_address,
        libc::SYS_set_robust_list,
        libc::SYS_rseq,
        libc::SYS_poll,
        libc::SYS_ppoll,
        libc::SYS_sched_getaffinity,
        libc::SYS_getuid,
        libc::SYS_geteuid,
        libc::SYS_getgid,
        libc::SYS_getegid,
        libc::SYS_getpid,
        libc::SYS_gettid,
        libc::SYS_tgkill,
        libc::SYS_uname,
        libc::SYS_exit,
        libc::SYS_exit_group,
    ];
    for &nr in allowed {
        rules.insert(nr, vec![]);
    }
    #[cfg(target_arch = "x86_64")]
    {
        rules.insert(libc::SYS_arch_prctl, vec![]);
        rules.insert(libc::SYS_stat, vec![]);
        rules.insert(libc::SYS_open, vec![]);
    }

    let filter = SeccompFilter::new(
        rules,
        SeccompAction::KillProcess,
        SeccompAction::Allow,
        current_target_arch()?,
    )
    .map_err(|e| format!("failed to construct stage-1 seccomp filter: {e}"))?;

    let prog =
        BpfProgram::try_from(filter).map_err(|e| format!("failed to compile stage-1 BPF: {e}"))?;

    // Serialize sock_filter instructions (u16 code, u8 jt, u8 jf, u32 k) in native endianness for bwrap --seccomp.
    let mut bytes = Vec::with_capacity(prog.len() * 8);
    for inst in &prog {
        bytes.extend_from_slice(&inst.code.to_ne_bytes());
        bytes.push(inst.jt);
        bytes.push(inst.jf);
        bytes.extend_from_slice(&inst.k.to_ne_bytes());
    }
    Ok(bytes)
}

/// Applies Stage-2 `seccomp-bpf` (`PR_SET_NO_NEW_PRIVS` + `SECCOMP_SET_MODE_FILTER`) in the
/// current single-threaded worker process (100% safe via `seccompiler::apply_filter`).
#[cfg(target_os = "linux")]
pub fn apply_stage2_seccomp() -> Result<(), String> {
    let prog = build_stage2_program()?;
    seccompiler::apply_filter(&prog).map_err(|e| format!("seccompiler::apply_filter failed: {e}"))
}

/// Non-Linux no-op stub (macOS uses Seatbelt, Windows uses AppContainer + JobObject).
#[cfg(not(target_os = "linux"))]
pub fn apply_stage2_seccomp() -> Result<(), String> {
    Ok(())
}
