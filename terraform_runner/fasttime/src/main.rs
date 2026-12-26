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
//! a seccomp filter of its own). Linux on amd64 and arm64.
//!
//! On macOS there is no such tracing, but there Go goes through libSystem: the
//! command runs with a library in DYLD_INSERT_LIBRARIES that does the same to
//! the functions Go uses (see preload.rs).

#[cfg(not(any(
    target_os = "macos",
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
)))]
compile_error!("fasttime supports Linux amd64 and arm64, and macOS, only");

macro_rules! warn {
    ($($arg:tt)*) => { eprintln!("fasttime: {}", format_args!($($arg)*)) };
}

#[cfg(target_os = "linux")]
mod arch;
#[cfg(target_os = "linux")]
mod elf;
#[cfg(target_os = "linux")]
mod filter;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "linux")]
mod ptrace;
#[cfg_attr(target_os = "macos", allow(dead_code))] // the preload library matches names
mod speedup;
#[cfg(target_os = "linux")]
mod trace;

#[cfg(target_os = "linux")]
use linux::run_sped_up;
#[cfg(target_os = "macos")]
use macos::run_sped_up;
use std::env;
use std::ffi::CString;
use std::io;
use std::os::unix::ffi::OsStringExt;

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
    let Some(rules) = speedup::parse_speedup(env::var_os("INFRAWEAVE_LOCAL_SPEEDUP").as_deref())
    else {
        warn!("INFRAWEAVE_LOCAL_SPEEDUP must be comma-separated NAME=FACTOR entries, each FACTOR a whole number from 0 to 100");
        return 2;
    };
    if rules.is_empty() {
        return exec(&argv);
    }
    run_sped_up(&argv, rules)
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
