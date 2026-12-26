//! Runs the command traced, which is how its providers are sped up on Linux.

use crate::{exec, filter, ptrace, trace};
use std::env;
use std::ffi::CString;
use std::io;
use std::os::fd::{FromRawFd, OwnedFd};
use std::sync::atomic::{AtomicI32, Ordering};

/// The command's pid, for forwarding signals to it.
static ROOT: AtomicI32 = AtomicI32::new(0);

/// Runs the command to its end; returns its exit code, or 128 + the signal
/// that killed it.
pub fn run_sped_up(argv: &[CString], rules: Vec<(Vec<u8>, u32)>) -> i32 {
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
            libc::_exit(exec(argv));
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
