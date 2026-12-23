//! The seccomp filter: it stops only futex(FUTEX_WAIT) with a timeout and
//! epoll_pwait with a timeout above 0, so everything else runs untraced.

use crate::arch::AUDIT_ARCH;
use std::io;

/// SECCOMP_RET_DATA of the stops, telling which call stopped.
pub const TRACE_FUTEX: u32 = 1;
pub const TRACE_EPOLL: u32 = 2;

const RET_TRACE: u32 = 0x7ff0_0000;
const RET_ALLOW: u32 = 0x7fff_0000;

// Classic BPF opcodes.
const LD_ABS: u16 = 0x20; // BPF_LD | BPF_W | BPF_ABS
const AND_K: u16 = 0x54; // BPF_ALU | BPF_AND | BPF_K
const JEQ_K: u16 = 0x15; // BPF_JMP | BPF_JEQ | BPF_K
const JSET_K: u16 = 0x45; // BPF_JMP | BPF_JSET | BPF_K
const RET_K: u16 = 0x06; // BPF_RET | BPF_K

/// Offsets in `struct seccomp_data` (both architectures are little-endian).
const NR: u32 = 0;
const ARCH: u32 = 4;
const ARG1: u32 = 24;
const ARG3_LO: u32 = 40;
const ARG3_HI: u32 = 44;

/// FUTEX_WAIT, after clearing FUTEX_PRIVATE_FLAG and FUTEX_CLOCK_REALTIME.
const FUTEX_WAIT: u32 = 0;
const FUTEX_CMD_MASK: u32 = !(128 | 256);

/// `struct sock_filter`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Insn {
    code: u16,
    jt: u8,
    jf: u8,
    k: u32,
}

const fn op(code: u16, k: u32) -> Insn {
    Insn {
        code,
        jt: 0,
        jf: 0,
        k,
    }
}

/// A conditional jump from instruction `at` to `yes` or `no`.
const fn jump(code: u16, k: u32, at: usize, yes: usize, no: usize) -> Insn {
    let (jt, jf) = ((yes - at - 1) as u8, (no - at - 1) as u8);
    Insn { code, jt, jf, k }
}

pub fn program() -> [Insn; 18] {
    const IS_EPOLL: usize = 11;
    const TRACE_FUTEX_AT: usize = 15;
    const TRACE_EPOLL_AT: usize = 16;
    const ALLOW: usize = 17;
    let (futex, epoll_pwait) = (libc::SYS_futex as u32, libc::SYS_epoll_pwait as u32);
    [
        op(LD_ABS, ARCH),
        jump(JEQ_K, AUDIT_ARCH, 1, 2, ALLOW),
        op(LD_ABS, NR),
        jump(JEQ_K, futex, 3, 4, IS_EPOLL),
        op(LD_ABS, ARG1),
        op(AND_K, FUTEX_CMD_MASK),
        jump(JEQ_K, FUTEX_WAIT, 6, 7, ALLOW),
        op(LD_ABS, ARG3_LO), // the timeout pointer: trace unless NULL
        jump(JEQ_K, 0, 8, 9, TRACE_FUTEX_AT),
        op(LD_ABS, ARG3_HI),
        jump(JEQ_K, 0, 10, ALLOW, TRACE_FUTEX_AT),
        // The accumulator still holds the system call number here.
        jump(JEQ_K, epoll_pwait, IS_EPOLL, 12, ALLOW),
        op(LD_ABS, ARG3_LO), // the timeout: trace if above 0
        jump(JEQ_K, 0, 13, ALLOW, 14),
        jump(JSET_K, 0x8000_0000, 14, ALLOW, TRACE_EPOLL_AT),
        op(RET_K, RET_TRACE | TRACE_FUTEX),
        op(RET_K, RET_TRACE | TRACE_EPOLL),
        op(RET_K, RET_ALLOW),
    ]
}

/// Installs the filter on this process (and so on what it execs).
pub fn install() -> io::Result<()> {
    let prog = program();
    #[repr(C)]
    struct SockFprog {
        len: u16,
        filter: *const Insn,
    }
    let fprog = SockFprog {
        len: prog.len() as u16,
        filter: prog.as_ptr(),
    };
    const SECCOMP_MODE_FILTER: libc::c_ulong = 2;
    // SAFETY: fprog points at a valid program that outlives the calls.
    let failed = unsafe {
        libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0
            || libc::prctl(libc::PR_SET_SECCOMP, SECCOMP_MODE_FILTER, &raw const fprog) != 0
    };
    if failed {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs the program the way the kernel does, on a `struct seccomp_data`.
    fn run(arch: u32, nr: i64, args: [u64; 6]) -> u32 {
        let mut data = [0u8; 64];
        data[..4].copy_from_slice(&(nr as u32).to_le_bytes());
        data[4..8].copy_from_slice(&arch.to_le_bytes());
        for (i, a) in args.iter().enumerate() {
            data[16 + 8 * i..24 + 8 * i].copy_from_slice(&a.to_le_bytes());
        }
        let (prog, mut acc, mut pc) = (program(), 0u32, 0usize);
        loop {
            let i = prog[pc];
            pc += 1;
            let skip = |taken: bool| if taken { i.jt } else { i.jf } as usize;
            match i.code {
                LD_ABS => acc = u32::from_le_bytes(data[i.k as usize..][..4].try_into().unwrap()),
                AND_K => acc &= i.k,
                JEQ_K => pc += skip(acc == i.k),
                JSET_K => pc += skip(acc & i.k != 0),
                RET_K => return i.k,
                code => panic!("unexpected instruction {code:#x}"),
            }
        }
    }

    fn check(nr: i64, args: [u64; 6]) -> u32 {
        run(AUDIT_ARCH, nr, args)
    }

    const PRIVATE: u64 = 128;
    const TIMEOUT: u64 = 0x7fff_1234_5678;

    #[test]
    fn traces_only_futex_wait_with_a_timeout() {
        let (futex, trace) = (libc::SYS_futex, RET_TRACE | TRACE_FUTEX);
        assert_eq!(check(futex, [1, 0, 0, TIMEOUT, 0, 0]), trace);
        assert_eq!(check(futex, [1, PRIVATE, 0, TIMEOUT, 0, 0]), trace);
        assert_eq!(check(futex, [1, PRIVATE, 0, 0x1_0000_0000, 0, 0]), trace);
        assert_eq!(check(futex, [1, PRIVATE, 0, 0, 0, 0]), RET_ALLOW); // no timeout
        assert_eq!(check(futex, [1, PRIVATE | 1, 1, 0, 0, 0]), RET_ALLOW); // FUTEX_WAKE
        assert_eq!(check(futex, [1, PRIVATE | 9, 0, TIMEOUT, 0, 0]), RET_ALLOW);
        // WAIT_BITSET
    }

    #[test]
    fn traces_only_epoll_pwait_with_a_timeout_above_0() {
        let (epoll, trace) = (libc::SYS_epoll_pwait, RET_TRACE | TRACE_EPOLL);
        assert_eq!(check(epoll, [3, 0, 128, 1, 0, 0]), trace);
        assert_eq!(check(epoll, [3, 0, 128, 10_000, 0, 0]), trace);
        assert_eq!(check(epoll, [3, 0, 128, 0, 0, 0]), RET_ALLOW);
        assert_eq!(check(epoll, [3, 0, 128, u32::MAX as u64, 0, 0]), RET_ALLOW);
        // -1
    }

    #[test]
    fn allows_other_calls_and_architectures() {
        assert_eq!(
            check(libc::SYS_nanosleep, [TIMEOUT, 0, 0, 0, 0, 0]),
            RET_ALLOW
        );
        let other_arch = run(0x4000_0003, libc::SYS_futex, [1, 0, 0, TIMEOUT, 0, 0]);
        assert_eq!(other_arch, RET_ALLOW);
    }
}
