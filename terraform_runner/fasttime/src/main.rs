//! fasttime: run a command, making the timed waits of selected processes in
//! its process tree shorter: the Terraform providers in INFRAWEAVE_LOCAL_SPEEDUP.
//!
//! ```text
//! fasttime command [args...]
//! ```
//!
//! Meant for running `tofu` against a local AWS emulator, where the AWS
//! provider's polling, sleeps and retry backoff dominate the run time. The
//! provider itself is not modified, so its lock file hashes stay valid.
//!
//! The provider is a static Go binary, so LD_PRELOAD tricks do not apply. Go
//! reads the monotonic clock through the vDSO and sleeps in futex(FUTEX_WAIT)
//! and epoll_pwait, so for a matching process this:
//!   - redirects the vDSO's clock_gettime to a stub that makes the real system
//!     call and, for CLOCK_MONOTONIC only, returns base + (now - base) * factor
//!     (CLOCK_REALTIME is left alone, so TLS and SigV4 signing keep working);
//!   - divides the timeout of those two system calls by the factor, rounding
//!     up so that it never becomes 0.
//!
//! The two together keep Go's timers consistent: a 10s sleep reads as 10s on
//! the process's clock and takes 10s / factor of real time.
//!
//! Environment:
//!   INFRAWEAVE_LOCAL_SPEEDUP  the providers to speed up, and by how much:
//!                     comma-separated NAME=FACTOR entries, e.g. "aws=10,auth0=5"
//!                     (set by `infraweave local up --speedup`). NAME is the
//!                     provider's type: its binary is terraform-provider-NAME
//!                     or terraform-provider-NAME_vX.Y.Z. FACTOR is a whole
//!                     number 0..100; 0 or 1 is normal speed. With no entry
//!                     above 1, fasttime runs the command directly.
//!   FASTTIME_DEBUG    if set, log each process that is sped up to stderr.
//!
//! Works as non-root under Docker's default seccomp profile (it uses ptrace and
//! a seccomp filter of its own). Linux amd64 and arm64 only.

#[cfg(not(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
)))]
compile_error!("fasttime supports Linux amd64 and arm64 only");

macro_rules! warn {
    ($($arg:tt)*) => { eprintln!("fasttime: {}", format_args!($($arg)*)) };
}

mod arch;
mod elf;
mod filter;
mod ptrace;
mod trace;

use std::env;
use std::ffi::{CString, OsStr};
use std::io;
use std::os::fd::{FromRawFd, OwnedFd};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::sync::atomic::{AtomicI32, Ordering};

/// The command's pid, for forwarding signals to it.
static ROOT: AtomicI32 = AtomicI32::new(0);

fn main() {
    std::process::exit(run());
}

fn run() -> i32 {
    let argv: Vec<CString> = env::args_os()
        .skip(1)
        .map(|a| CString::new(a.into_vec()).expect("arguments have no NUL bytes"))
        .collect();
    if argv.is_empty() {
        eprintln!("usage: fasttime command [args...]");
        return 2;
    }
    let Some(rules) = parse_speedup(env::var_os("INFRAWEAVE_LOCAL_SPEEDUP").as_deref()) else {
        warn!("INFRAWEAVE_LOCAL_SPEEDUP must be comma-separated NAME=FACTOR entries, each FACTOR a whole number from 0 to 100");
        return 2;
    };
    if rules.is_empty() {
        return exec(&argv);
    }

    // SAFETY: fds has room for the two descriptors; this process has a single
    // thread, so the child may do anything after fork.
    let mut fds = [0; 2];
    let child = unsafe {
        match libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) {
            0 => libc::fork(),
            _ => -1,
        }
    };
    if child == -1 {
        warn!("pipe or fork: {}", io::Error::last_os_error());
        return 125;
    }
    let [status_read, status_write] = fds;
    if child == 0 {
        // SAFETY: closes the child's copy of the read end and exits the child.
        unsafe {
            libc::close(status_read);
            start_traced(status_write);
            libc::_exit(exec(&argv));
        }
    }
    // SAFETY: the write end is the child's; the read end is owned by nothing else.
    let status_pipe = unsafe {
        libc::close(status_write);
        OwnedFd::from_raw_fd(status_read)
    };
    ROOT.store(child, Ordering::Relaxed);
    forward_signals();

    let st = loop {
        match trace::wait(child) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => {
                warn!("waitpid: {e}");
                return 125;
            }
            Ok((_, st)) => break st,
        }
    };
    if !libc::WIFSTOPPED(st) {
        return trace::exit_code(st); // not traced: it ran by itself
    }
    if let Err(e) = ptrace::set_options(child) {
        warn!("PTRACE_SETOPTIONS: {e}");
        // SAFETY: kills our own child.
        unsafe { libc::kill(child, libc::SIGKILL) };
        return 125;
    }
    let debug = env::var_os("FASTTIME_DEBUG").is_some();
    trace::Tracer::new(child, rules, debug, status_pipe).run()
}

/// In the child: lets the parent trace it and installs the seccomp filter.
/// Failing either, the command still runs, at normal speed; a byte on the
/// status pipe tells the parent that there is no filter.
fn start_traced(status_write: i32) {
    if let Err(e) = ptrace::trace_me() {
        return warn!("cannot trace ({e}); running at normal speed");
    }
    // SAFETY: stops this process until the parent has set its options.
    unsafe { libc::raise(libc::SIGSTOP) };
    if let Err(e) = filter::install() {
        warn!("cannot install the seccomp filter ({e}); running at normal speed");
        // SAFETY: writes one byte from a valid buffer.
        unsafe { libc::write(status_write, b"x".as_ptr().cast(), 1) };
    }
}

/// Replaces this process with the command, or returns the exit code for not
/// being able to.
fn exec(argv: &[CString]) -> i32 {
    let mut ptrs: Vec<_> = argv.iter().map(|a| a.as_ptr()).collect();
    ptrs.push(std::ptr::null());
    // SAFETY: ptrs is a NULL-terminated array of C strings that outlive the
    // call. The Rust runtime ignores SIGPIPE; the command gets the default.
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
        libc::execvp(ptrs[0], ptrs.as_ptr());
    }
    let err = io::Error::last_os_error();
    warn!("{}: {err}", argv[0].to_string_lossy());
    if err.raw_os_error() == Some(libc::ENOENT) {
        127
    } else {
        126
    }
}

/// Forwards the signals sent to us to the command, except those from the
/// terminal (si_code SI_KERNEL), which the command gets too.
fn forward_signals() {
    extern "C" fn forward(sig: i32, info: *mut libc::siginfo_t, _: *mut libc::c_void) {
        const SI_KERNEL: i32 = 0x80;
        let root = ROOT.load(Ordering::Relaxed);
        // SAFETY: the kernel passes a valid siginfo; kill is async-signal-safe.
        unsafe {
            if root > 0 && (*info).si_code != SI_KERNEL {
                libc::kill(root, sig);
            }
        }
    }
    type Handler = extern "C" fn(i32, *mut libc::siginfo_t, *mut libc::c_void);
    // SAFETY: a zeroed sigaction is valid, and the handler is async-signal-safe.
    unsafe {
        let mut sa: libc::sigaction = std::mem::zeroed();
        sa.sa_sigaction = forward as Handler as libc::sighandler_t;
        sa.sa_flags = libc::SA_SIGINFO | libc::SA_RESTART;
        for sig in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP, libc::SIGQUIT] {
            libc::sigaction(sig, &sa, std::ptr::null_mut());
        }
    }
}

/// INFRAWEAVE_LOCAL_SPEEDUP: its entries above 1, each the provider binary's
/// name without the version (terraform-provider-NAME) and its factor; None
/// when an entry is invalid.
fn parse_speedup(value: Option<&OsStr>) -> Option<Vec<(Vec<u8>, u32)>> {
    let value = value.map(OsStr::as_bytes).unwrap_or_default();
    let mut rules = Vec::new();
    for entry in value.split(|&b| b == b',').map(<[u8]>::trim_ascii) {
        if entry.is_empty() {
            continue;
        }
        let at = entry.iter().rposition(|&b| b == b'=')?;
        let (pattern, factor) = (entry[..at].trim_ascii(), parse_number(&entry[at + 1..])?);
        if pattern.is_empty() {
            return None;
        }
        if factor > 1 {
            rules.push(([b"terraform-provider-", pattern].concat(), factor));
        }
    }
    (rules.len() <= 255).then_some(rules)
}

/// A factor: a whole number from 0 to 100.
fn parse_number(v: &[u8]) -> Option<u32> {
    let v = std::str::from_utf8(v).ok()?.trim();
    v.parse().ok().filter(|f| *f <= 100)
}

#[test]
fn speedup_has_providers_with_their_own_factors() {
    let parse = |v: &str| parse_speedup(Some(OsStr::new(v)));
    let rules = |r: &[(&str, u32)]| {
        let binary = |name: &str| format!("terraform-provider-{name}").into_bytes();
        Some(r.iter().map(|(name, f)| (binary(name), *f)).collect())
    };
    assert_eq!(
        (parse_speedup(None), parse(""), parse(" , ")),
        (rules(&[]), rules(&[]), rules(&[]))
    );
    assert_eq!(
        parse("aws=10, auth0 = 5 ,"),
        rules(&[("aws", 10), ("auth0", 5)])
    );
    assert_eq!(
        parse("aws=1, auth0=0, google=100"),
        rules(&[("google", 100)])
    );
    for invalid in [
        "aws", "=10", "aws=", "aws=fast", "aws=2.5", "aws=101", "aws=-1",
    ] {
        assert_eq!(parse(invalid), None, "{invalid}");
    }
}
