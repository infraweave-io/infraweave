//! The tracer: it follows the command's process tree, patches matching
//! processes as they exec and shortens their timeouts at the filter's stops.

use crate::arch::{self, Regs};
use crate::filter::{TRACE_EPOLL, TRACE_FUTEX};
use crate::{elf, ptrace};
use libc::pid_t;
use std::fs::File;
use std::io::{self, Read};
use std::os::fd::OwnedFd;
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;

/// PID_MAX_LIMIT on 64-bit: every pid is below it.
const PID_LIMIT: usize = 1 << 22;
const NSEC_PER_SEC: i64 = 1_000_000_000;

const KNOWN: u8 = 1; // its attach stop has been seen
const MATCHED: u8 = 2; // speed this process up
const AWAIT_EXEC_EXIT: u8 = 4; // matched at exec; patch at the execve exit stop

/// The stop of a system call entry or exit (with PTRACE_O_TRACESYSGOOD).
const SYSCALL_STOP: i32 = libc::SIGTRAP | 0x80;

pub struct Tracer {
    root: pid_t,
    /// The providers to speed up, as binary names without the version, and by how much.
    rules: Vec<(Vec<u8>, i64)>,
    debug: bool,
    /// Read at the command's exec: a byte on it means there is no filter.
    status_pipe: Option<OwnedFd>,
    disabled: bool,
    state: Vec<u8>,
    /// For each matched process, the index of its rule.
    rule: Vec<u8>,
    /// Set when the command exits during a wait of our own.
    root_exit: Option<i32>,
}

pub fn wait(pid: pid_t) -> io::Result<(pid_t, i32)> {
    let mut st = 0;
    // SAFETY: st is a valid int.
    match unsafe { libc::waitpid(pid, &mut st, libc::__WALL) } {
        -1 => Err(io::Error::last_os_error()),
        pid => Ok((pid, st)),
    }
}

pub fn exit_code(st: i32) -> i32 {
    if libc::WIFEXITED(st) {
        libc::WEXITSTATUS(st)
    } else {
        128 + libc::WTERMSIG(st)
    }
}

impl Tracer {
    pub fn new(root: pid_t, rules: Vec<(Vec<u8>, u32)>, debug: bool, pipe: OwnedFd) -> Self {
        let mut state = vec![0; PID_LIMIT];
        state[root as usize] = KNOWN;
        Tracer {
            root,
            rules: rules.into_iter().map(|(p, f)| (p, f.into())).collect(),
            debug,
            status_pipe: Some(pipe),
            disabled: false,
            state,
            rule: vec![0; PID_LIMIT],
            root_exit: None,
        }
    }

    fn get(&self, pid: pid_t) -> u8 {
        self.state.get(pid as usize).copied().unwrap_or(0)
    }

    fn set(&mut self, pid: pid_t, value: u8) {
        if let Some(s) = self.state.get_mut(pid as usize) {
            *s = value;
        }
    }

    /// The factor of a matched process.
    fn factor(&self, pid: pid_t) -> i64 {
        let rule = self.rule.get(pid as usize).copied().unwrap_or(0);
        self.rules[rule as usize].1
    }

    fn exited(&mut self, pid: pid_t, st: i32) {
        self.set(pid, 0);
        if pid == self.root {
            self.root_exit = Some(exit_code(st));
        }
    }

    /// Resumes the command, then runs until it exits; returns its exit code.
    pub fn run(&mut self) -> i32 {
        let _ = ptrace::cont(self.root, 0);
        while self.root_exit.is_none() {
            let (pid, st) = match wait(-1) {
                Ok(r) => r,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => {
                    warn!("waitpid: {e}");
                    return 125;
                }
            };
            if !libc::WIFSTOPPED(st) {
                self.exited(pid, st);
                continue;
            }
            let (sig, event, state) = (libc::WSTOPSIG(st), (st as u32) >> 16, self.get(pid));
            let mut deliver = 0;
            if event != 0 {
                let msg = ptrace::event_msg(pid);
                match event {
                    ptrace::EVENT_SECCOMP if state & MATCHED != 0 => {
                        self.scale_timeout(pid, msg as u32)
                    }
                    ptrace::EVENT_CLONE | ptrace::EVENT_FORK | ptrace::EVENT_VFORK => {
                        // A thread, or a copy of this process (until it execs).
                        let new = msg as pid_t;
                        self.set(new, self.get(new) | (state & MATCHED));
                        if state & MATCHED != 0 && (new as usize) < PID_LIMIT {
                            self.rule[new as usize] = self.rule[pid as usize];
                        }
                    }
                    ptrace::EVENT_EXEC => self.exec_event(pid, msg as pid_t),
                    _ => {}
                }
            } else if sig == SYSCALL_STOP && state & AWAIT_EXEC_EXIT != 0 {
                // The execve exit stop of a matching process. Patching earlier
                // would be undone: execve's return value overwrites the registers.
                self.set(pid, state & !AWAIT_EXEC_EXIT);
                match self.patch(pid, &mut deliver) {
                    Err(why) => {
                        self.set(pid, self.get(pid) & !MATCHED);
                        warn!("pid {pid} runs at normal speed: {why}");
                    }
                    Ok(()) if self.debug => {
                        let exe = exe(pid).unwrap_or_default();
                        warn!(
                            "speeding up pid {pid} ({}) {}x",
                            exe.display(),
                            self.factor(pid)
                        );
                    }
                    Ok(()) => {}
                }
                if self.get(pid) == 0 {
                    continue; // it exited while being patched
                }
            } else if state & KNOWN == 0 && sig == libc::SIGSTOP {
                self.set(pid, state | KNOWN); // a new tracee's attach stop
            } else if sig != SYSCALL_STOP && !is_group_stop(pid, sig) {
                deliver = sig;
            }
            let _ = if self.get(pid) & AWAIT_EXEC_EXIT != 0 {
                ptrace::syscall(pid, deliver)
            } else {
                ptrace::cont(pid, deliver)
            };
        }
        self.root_exit.unwrap_or(125)
    }

    /// `pid` has exec'd; `former` is the pid it had (another thread's, when a
    /// thread other than the leader exec'd and took over the leader's pid).
    fn exec_event(&mut self, pid: pid_t, former: pid_t) {
        self.set(former, 0);
        if pid == self.root {
            if let Some(pipe) = self.status_pipe.take() {
                // Our child closed its end at exec; a byte means no filter.
                self.disabled = matches!(File::from(pipe).read(&mut [0]), Ok(1));
            }
        }
        let name = exe(pid).and_then(|e| Some(e.file_name()?.as_bytes().to_vec()));
        let rule = name.and_then(|n| self.rules.iter().position(|(p, _)| is_provider(&n, p)));
        match rule {
            Some(rule) if !self.disabled => {
                self.set(pid, KNOWN | MATCHED | AWAIT_EXEC_EXIT);
                self.rule[pid as usize] = rule as u8;
            }
            _ => self.set(pid, KNOWN),
        }
    }

    /// Called at the execve exit stop of a matching process, before it runs
    /// any of its own code: maps a page with the clock stub and points the
    /// vDSO's clock_gettime at it.
    fn patch(&mut self, pid: pid_t, pending: &mut i32) -> Result<(), String> {
        let saved = ptrace::get_regs(pid).map_err(|_| "cannot read its registers")?;
        let (start, end) = vdso(pid)
            .filter(|&(s, e)| e > s && e - s <= 1 << 20)
            .ok_or("it has no vDSO")?;
        let mut img = vec![0; (end - start) as usize];
        ptrace::read(pid, start, &mut img).map_err(|_| "cannot read its vDSO")?;
        let symbol = arch::VDSO_CLOCK_GETTIME;
        let (off, size) =
            elf::find_symbol(&img, symbol).ok_or(format!("no {symbol} in its vDSO"))?;
        let jump_len = arch::jump(0).len() as u64;
        // The jump must not run into the next function.
        if size < jump_len || off + jump_len > img.len() as u64 {
            return Err(format!("{symbol} is too short to patch"));
        }

        let prot = (libc::PROT_READ | libc::PROT_EXEC) as u64;
        let flags = (libc::MAP_PRIVATE | libc::MAP_ANONYMOUS) as u64;
        let mmap = [0, 4096, prot, flags, u64::MAX, 0]; // fd -1
        let page = self
            .inject_syscall(pid, &saved, libc::SYS_mmap as u64, mmap, pending)
            .ok_or("cannot run mmap in it")?;
        if page >= -4096i64 as u64 {
            return Err("mmap failed in it".into());
        }
        let stub = arch::stub(monotonic_ns(), self.factor(pid));
        ptrace::write(pid, page, &stub)
            .and_then(|()| ptrace::write(pid, start + off, &arch::jump(page)))
            .map_err(|_| "cannot write to its memory".into())
    }

    /// Runs one system call in `pid`, which must be in a syscall-exit stop
    /// with the registers `saved`. Puts a syscall instruction at the current
    /// pc for the duration, then restores the instruction and the registers.
    fn inject_syscall(
        &mut self,
        pid: pid_t,
        saved: &Regs,
        nr: u64,
        args: [u64; 6],
        pending: &mut i32,
    ) -> Option<u64> {
        let pc = saved[arch::PC];
        let mut orig = vec![0; arch::SYSCALL_INSN.len()];
        ptrace::read(pid, pc, &mut orig).ok()?;
        ptrace::write(pid, pc, arch::SYSCALL_INSN).ok()?;

        let mut regs = *saved;
        regs[arch::NR] = nr;
        if let Some(i) = arch::ORIG_NR {
            regs[i] = u64::MAX;
        }
        for (i, a) in arch::ARGS.into_iter().zip(args) {
            regs[i] = a;
        }
        let mut run = || {
            ptrace::set_regs(pid, &regs).ok()?;
            for _ in 0..2 {
                // to the system call's entry, then to its exit
                ptrace::syscall(pid, 0).ok()?;
                self.wait_syscall_stop(pid, pending)?;
            }
            Some(ptrace::get_regs(pid).ok()?[arch::RET])
        };
        let result = run();
        ptrace::write(pid, pc, &orig)
            .and_then(|()| ptrace::set_regs(pid, saved))
            .ok()?;
        result
    }

    /// Waits for `pid`'s next system call stop. Signals that arrive meanwhile
    /// are held back in `pending` (the last one wins) for the caller to deliver.
    fn wait_syscall_stop(&mut self, pid: pid_t, pending: &mut i32) -> Option<()> {
        for _ in 0..64 {
            let st = match wait(pid) {
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                r => r.ok()?.1,
            };
            if !libc::WIFSTOPPED(st) {
                self.exited(pid, st);
                return None;
            }
            if libc::WSTOPSIG(st) == SYSCALL_STOP {
                return Some(());
            }
            if st >> 16 == 0 {
                *pending = libc::WSTOPSIG(st);
            }
            ptrace::syscall(pid, 0).ok()?;
        }
        None
    }

    /// At a filter stop: shortens the timeout of the call about to be made.
    fn scale_timeout(&self, pid: pid_t, which: u32) {
        let Ok(mut regs) = ptrace::get_regs(pid) else {
            return;
        };
        let (arg, factor) = (arch::ARGS[3], self.factor(pid));
        if which == TRACE_FUTEX {
            // A relative timeout, in the caller's memory (the kernel only reads it).
            let mut ts = [0u8; 16];
            if ptrace::read(pid, regs[arg], &mut ts).is_ok() {
                let (sec, nsec) = (ts[..8].try_into().unwrap(), ts[8..].try_into().unwrap());
                if let Some((sec, nsec)) =
                    scale_timespec(i64::from_le_bytes(sec), i64::from_le_bytes(nsec), factor)
                {
                    let _ = ptrace::write(
                        pid,
                        regs[arg],
                        &[sec.to_le_bytes(), nsec.to_le_bytes()].concat(),
                    );
                }
            }
        } else if which == TRACE_EPOLL {
            if let Some(ms) = scale_millis(regs[arg] as i32, factor) {
                regs[arg] = ms as u64;
                let _ = ptrace::set_regs(pid, &regs);
            }
        }
    }
}

/// A relative futex timeout divided by `factor`, rounded up so that it never
/// becomes 0; None to leave it: invalid (the kernel rejects it), effectively
/// forever, or 0.
fn scale_timespec(sec: i64, nsec: i64, factor: i64) -> Option<(i64, i64)> {
    if sec < 0 || !(0..NSEC_PER_SEC).contains(&nsec) || sec > i64::MAX / NSEC_PER_SEC - 1 {
        return None;
    }
    let ns = sec * NSEC_PER_SEC + nsec;
    let ns = (ns > 0).then(|| (ns + factor - 1) / factor)?;
    Some((ns / NSEC_PER_SEC, ns % NSEC_PER_SEC))
}

/// An epoll timeout in ms divided by `factor`, rounded up; None to leave it:
/// 0 (poll) or negative (forever).
fn scale_millis(ms: i32, factor: i64) -> Option<i32> {
    (ms > 0).then(|| ((ms as i64 + factor - 1) / factor) as i32)
}

/// Whether `file_name` is the provider binary `name` (terraform-provider-NAME),
/// with or without the version (_vX.Y.Z): `aws` is not `awscc`.
fn is_provider(file_name: &[u8], name: &[u8]) -> bool {
    file_name
        .strip_prefix(name)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with(b"_"))
}

/// A stop for a stop signal that is a group-stop rather than its delivery.
fn is_group_stop(pid: pid_t, sig: i32) -> bool {
    matches!(
        sig,
        libc::SIGSTOP | libc::SIGTSTP | libc::SIGTTIN | libc::SIGTTOU
    ) && ptrace::is_group_stop(pid)
}

fn exe(pid: pid_t) -> Option<PathBuf> {
    std::fs::read_link(format!("/proc/{pid}/exe")).ok()
}

/// The address range of `pid`'s vDSO.
pub fn vdso(pid: pid_t) -> Option<(u64, u64)> {
    let maps = std::fs::read_to_string(format!("/proc/{pid}/maps")).ok()?;
    let line = maps.lines().find(|l| l.ends_with("[vdso]"))?;
    let (start, end) = line.split(' ').next()?.split_once('-')?;
    Some((
        u64::from_str_radix(start, 16).ok()?,
        u64::from_str_radix(end, 16).ok()?,
    ))
}

/// Our own CLOCK_MONOTONIC in ns (fasttime itself is not sped up).
fn monotonic_ns() -> i64 {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: ts is a valid timespec.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
    ts.tv_sec * NSEC_PER_SEC + ts.tv_nsec
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn providers_match_by_name_with_or_without_the_version() {
        let aws = b"terraform-provider-aws";
        assert!(is_provider(b"terraform-provider-aws_v6.0.0_x5", aws));
        assert!(is_provider(b"terraform-provider-aws", aws));
        assert!(!is_provider(b"terraform-provider-awscc_v1.0.0", aws));
        assert!(!is_provider(b"tofu", aws));
    }

    #[test]
    fn timeouts_are_divided_and_rounded_up() {
        assert_eq!(scale_timespec(10, 0, 10), Some((1, 0)));
        assert_eq!(scale_timespec(1, 500_000_000, 10), Some((0, 150_000_000)));
        assert_eq!(scale_timespec(0, 1001, 1000), Some((0, 2)));
        assert_eq!(scale_millis(1000, 10), Some(100));
        assert_eq!(scale_millis(15, 10), Some(2));
        assert_eq!(scale_millis(1, 1000), Some(1));
    }

    #[test]
    fn zero_invalid_and_endless_timeouts_are_left_alone() {
        for (sec, nsec) in [(0, 0), (-1, 0), (0, -1), (0, NSEC_PER_SEC), (i64::MAX, 0)] {
            assert_eq!(scale_timespec(sec, nsec, 10), None, "{sec}s {nsec}ns");
        }
        assert!(scale_timespec(i64::MAX / NSEC_PER_SEC - 1, NSEC_PER_SEC - 1, 1000).is_some());
        assert_eq!(scale_millis(0, 10), None);
        assert_eq!(scale_millis(-1, 10), None);
    }
}
