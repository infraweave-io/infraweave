//! The library that `fasttime` loads into the command's processes on macOS
//! (empty on Linux, which needs none). In a provider to speed up it replaces the
//! functions Go's runtime reads the monotonic clock and sleeps with:
//!   - mach_absolute_time returns base + (now - base) * factor;
//!   - pthread_cond_timedwait_relative_np and kevent get their timeout divided
//!     by the factor, rounding up so that it never becomes 0.
//!
//! clock_gettime is left alone, so TLS and SigV4 signing keep working. Every
//! other process keeps factor 1. dyld ignores the library in a binary signed
//! with the hardened runtime, which then runs at normal speed.

#![cfg(target_os = "macos")]

mod speedup;

use libc::{c_int, c_void, kevent, pthread_cond_t, pthread_mutex_t, timespec};
use std::os::unix::ffi::OsStrExt;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

extern "C" {
    fn mach_absolute_time() -> u64;
    fn pthread_cond_timedwait_relative_np(
        cond: *mut pthread_cond_t,
        mutex: *mut pthread_mutex_t,
        timeout: *const timespec,
    ) -> c_int;
}

/// Set once, before the program starts.
static FACTOR: AtomicU64 = AtomicU64::new(1);
static BASE: AtomicU64 = AtomicU64::new(0);

#[used]
#[link_section = "__DATA,__mod_init_func"]
static INIT: extern "C" fn() = init;

extern "C" fn init() {
    let Some(factor) = this_process_factor() else {
        return;
    };
    // SAFETY: only reads the clock. Calls from this library reach the original.
    BASE.store(unsafe { mach_absolute_time() }, Relaxed);
    FACTOR.store(factor.into(), Relaxed);
    if std::env::var_os("FASTTIME_DEBUG").is_some() {
        let pid = std::process::id();
        eprintln!("fasttime: speeding up pid {pid} {factor}x");
    }
}

/// The factor of the provider this process runs, if it is one to speed up.
fn this_process_factor() -> Option<u32> {
    let rules = speedup::parse_speedup(std::env::var_os("INFRAWEAVE_LOCAL_SPEEDUP").as_deref())?;
    let exe = std::env::current_exe().ok()?.canonicalize().ok()?;
    let name = exe.file_name()?.as_bytes();
    let rule = (rules.iter()).find(|(provider, _)| speedup::is_provider(name, provider))?;
    Some(rule.1)
}

/// `timeout` divided by the factor, rounded up; None to use it as it is.
///
/// # Safety
/// `timeout` is null or points to a timespec.
unsafe fn shortened(timeout: *const timespec) -> Option<timespec> {
    let factor = FACTOR.load(Relaxed) as i128;
    if factor == 1 || timeout.is_null() {
        return None;
    }
    let ns = (*timeout).tv_sec as i128 * 1_000_000_000 + (*timeout).tv_nsec as i128;
    if ns <= 0 {
        return None;
    }
    let ns = (ns + factor - 1) / factor;
    Some(timespec {
        tv_sec: (ns / 1_000_000_000) as _,
        tv_nsec: (ns % 1_000_000_000) as _,
    })
}

unsafe extern "C" fn fast_mach_absolute_time() -> u64 {
    let (now, base) = (mach_absolute_time(), BASE.load(Relaxed));
    base + (now - base) * FACTOR.load(Relaxed)
}

unsafe extern "C" fn fast_cond_timedwait(
    cond: *mut pthread_cond_t,
    mutex: *mut pthread_mutex_t,
    timeout: *const timespec,
) -> c_int {
    let shorter = shortened(timeout);
    let timeout = shorter.as_ref().map_or(timeout, |t| t);
    pthread_cond_timedwait_relative_np(cond, mutex, timeout)
}

unsafe extern "C" fn fast_kevent(
    queue: c_int,
    changes: *const kevent,
    change_count: c_int,
    events: *mut kevent,
    event_count: c_int,
    timeout: *const timespec,
) -> c_int {
    let shorter = shortened(timeout);
    let timeout = shorter.as_ref().map_or(timeout, |t| t);
    libc::kevent(queue, changes, change_count, events, event_count, timeout)
}

/// An entry of dyld's interposing table: calls to `original` from anywhere but
/// this library go to `replacement`, which has the same signature.
#[repr(C)]
struct Interpose {
    replacement: *const c_void,
    original: *const c_void,
}

// SAFETY: addresses of functions, which never change.
unsafe impl Sync for Interpose {}

#[used]
#[link_section = "__DATA,__interpose"]
static INTERPOSE: [Interpose; 3] = [
    Interpose {
        replacement: fast_mach_absolute_time as *const c_void,
        original: mach_absolute_time as *const c_void,
    },
    Interpose {
        replacement: fast_cond_timedwait as *const c_void,
        original: pthread_cond_timedwait_relative_np as *const c_void,
    },
    Interpose {
        replacement: fast_kevent as *const c_void,
        original: libc::kevent as *const c_void,
    },
];
