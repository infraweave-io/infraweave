//! The ptrace requests fasttime makes, through the raw system call (whose
//! PTRACE_PEEKDATA returns the word through `data`, so errors are unambiguous).

use crate::arch::Regs;
use libc::{c_long, pid_t};
use std::io;

const TRACEME: c_long = 0;
const PEEKDATA: c_long = 2;
const POKEDATA: c_long = 5;
const CONT: c_long = 7;
const SYSCALL: c_long = 24;
const SETOPTIONS: c_long = 0x4200;
const GETEVENTMSG: c_long = 0x4201;
const GETSIGINFO: c_long = 0x4202;
const GETREGSET: c_long = 0x4204;
const SETREGSET: c_long = 0x4205;
/// TRACESYSGOOD | TRACEFORK | TRACEVFORK | TRACECLONE | TRACEEXEC |
/// TRACESECCOMP | EXITKILL
const OPTIONS: u64 = 0x1 | 0x2 | 0x4 | 0x8 | 0x10 | 0x80 | 0x10_0000;
const NT_PRSTATUS: u64 = 1;

pub const EVENT_FORK: u32 = 1;
pub const EVENT_VFORK: u32 = 2;
pub const EVENT_CLONE: u32 = 3;
pub const EVENT_EXEC: u32 = 4;
pub const EVENT_SECCOMP: u32 = 7;

/// # Safety
/// Where `req` writes through `data`, it must point at enough memory of ours.
unsafe fn ptrace(req: c_long, pid: pid_t, addr: u64, data: u64) -> io::Result<()> {
    match libc::syscall(libc::SYS_ptrace, req, pid as c_long, addr, data) {
        -1 => Err(io::Error::last_os_error()),
        _ => Ok(()),
    }
}

// SAFETY (all below): the only pointers passed are to locals of the right size.

pub fn trace_me() -> io::Result<()> {
    unsafe { ptrace(TRACEME, 0, 0, 0) }
}

pub fn set_options(pid: pid_t) -> io::Result<()> {
    unsafe { ptrace(SETOPTIONS, pid, 0, OPTIONS) }
}

/// Resumes a stopped tracee, delivering `sig` (0 for none).
pub fn cont(pid: pid_t, sig: i32) -> io::Result<()> {
    unsafe { ptrace(CONT, pid, 0, sig as u64) }
}

/// Resumes a stopped tracee until its next system call entry or exit.
pub fn syscall(pid: pid_t, sig: i32) -> io::Result<()> {
    unsafe { ptrace(SYSCALL, pid, 0, sig as u64) }
}

pub fn event_msg(pid: pid_t) -> u64 {
    let mut msg = 0u64;
    let _ = unsafe { ptrace(GETEVENTMSG, pid, 0, &raw mut msg as u64) };
    msg
}

/// Whether the tracee's stop is a group-stop rather than a signal's delivery.
pub fn is_group_stop(pid: pid_t) -> bool {
    let mut info = [0u64; 16]; // siginfo_t
    let r = unsafe { ptrace(GETSIGINFO, pid, 0, info.as_mut_ptr() as u64) };
    matches!(r, Err(e) if e.raw_os_error() == Some(libc::EINVAL))
}

fn regset(req: c_long, pid: pid_t, regs: *mut Regs) -> io::Result<()> {
    let iov = libc::iovec {
        iov_base: regs.cast(),
        iov_len: size_of::<Regs>(),
    };
    unsafe { ptrace(req, pid, NT_PRSTATUS, &raw const iov as u64) }
}

pub fn get_regs(pid: pid_t) -> io::Result<Regs> {
    let mut regs = [0; size_of::<Regs>() / 8];
    regset(GETREGSET, pid, &mut regs)?;
    Ok(regs)
}

pub fn set_regs(pid: pid_t, regs: &Regs) -> io::Result<()> {
    regset(SETREGSET, pid, (regs as *const Regs).cast_mut()) // only read
}

/// Calls `f(word address, offset in the word, range of buf)` for each word
/// that `len` bytes at `addr` touch.
fn words(
    addr: u64,
    len: usize,
    mut f: impl FnMut(u64, usize, std::ops::Range<usize>) -> io::Result<()>,
) -> io::Result<()> {
    let mut done = 0;
    while done < len {
        let at = addr + done as u64;
        let skip = (at & 7) as usize;
        let n = (8 - skip).min(len - done);
        f(at & !7, skip, done..done + n)?;
        done += n;
    }
    Ok(())
}

fn peek(pid: pid_t, addr: u64) -> io::Result<[u8; 8]> {
    let mut word = 0u64;
    unsafe { ptrace(PEEKDATA, pid, addr, &raw mut word as u64) }?;
    Ok(word.to_le_bytes())
}

/// Reads the tracee's memory at `addr` into `buf`.
pub fn read(pid: pid_t, addr: u64, buf: &mut [u8]) -> io::Result<()> {
    words(addr, buf.len(), |at, skip, r| {
        buf[r.clone()].copy_from_slice(&peek(pid, at)?[skip..skip + r.len()]);
        Ok(())
    })
}

/// Writes `buf` to the tracee's memory at `addr`; read-only pages (the
/// vDSO's included) too.
pub fn write(pid: pid_t, addr: u64, buf: &[u8]) -> io::Result<()> {
    words(addr, buf.len(), |at, skip, r| {
        let mut word = if r.len() == 8 { [0; 8] } else { peek(pid, at)? };
        word[skip..skip + r.len()].copy_from_slice(&buf[r]);
        unsafe { ptrace(POKEDATA, pid, at, u64::from_le_bytes(word)) }
    })
}
