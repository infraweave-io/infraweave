//! The per-architecture parts: registers, instructions and the clock stub.
//!
//! The stub replaces the vDSO's clock_gettime in a sped-up process. It is
//! copied into a page of that process, so it is position independent and only
//! addresses its own constants (base and factor, filled in in the copy).

pub use imp::*;

#[cfg(target_arch = "x86_64")]
mod imp {
    pub const AUDIT_ARCH: u32 = 0xC000_003E; // AUDIT_ARCH_X86_64
    pub const VDSO_CLOCK_GETTIME: &str = "__vdso_clock_gettime";
    pub const SYSCALL_INSN: &[u8] = &[0x0f, 0x05]; // syscall

    /// `struct user_regs_struct`, as words, and the indexes fasttime uses.
    pub type Regs = [u64; 27];
    pub const ARGS: [usize; 6] = [14, 13, 12, 7, 9, 8]; // rdi rsi rdx r10 r8 r9
    pub const NR: usize = 10; // rax
    pub const RET: usize = 10; // rax
    pub const PC: usize = 16; // rip
    /// orig_rax: -1 while injecting, so the kernel won't restart a system call.
    pub const ORIG_NR: Option<usize> = Some(15);

    /// All the room there may be: some kernels' clock_gettime is only a jump.
    pub const JUMP_LEN: usize = 5;

    /// `jmp target`, to run at `from`; None if it is more than 2 GiB away.
    pub fn jump(from: u64, target: u64) -> Option<Vec<u8>> {
        let distance = target.wrapping_sub(from + JUMP_LEN as u64) as i64;
        let distance = i32::try_from(distance).ok()?;
        Some([&[0xe9][..], &distance.to_le_bytes()].concat())
    }

    /// Addresses to try to map the stub at, for `jump` to reach it from a vDSO
    /// at `start..end`. Above it there is little but free space; far below it,
    /// clear of the stack, in case it is at the end of the address space.
    pub fn stub_addresses(start: u64, end: u64) -> Vec<u64> {
        const MIB: u64 = 1 << 20;
        [0, 1, 16, 256]
            .map(|mib| end + mib * MIB)
            .into_iter()
            .chain([1024, 1536].map(|mib| start.saturating_sub(mib * MIB)))
            .collect()
    }

    // SysV ABI: clockid in rdi, struct timespec * in rsi, result in rax.
    core::arch::global_asm!(
        ".pushsection .text",
        ".balign 16",
        ".globl ft_stub_start",
        ".hidden ft_stub_start",
        "ft_stub_start:",
        "  mov $228, %eax", // __NR_clock_gettime
        "  syscall",        // clobbers rcx, r11
        "  test %rax, %rax",
        "  jnz .Lft_done",
        "  cmp $1, %edi", // CLOCK_MONOTONIC
        "  jne .Lft_done",
        "  mov (%rsi), %rcx",
        "  imul $1000000000, %rcx, %rcx",
        "  add 8(%rsi), %rcx", // rcx = now in ns
        "  mov .Lft_base(%rip), %rdx",
        "  sub %rdx, %rcx",
        "  imul .Lft_factor(%rip), %rcx",
        "  add %rdx, %rcx", // rcx = base + (now - base) * factor
        "  mov %rcx, %rax",
        "  xor %edx, %edx",
        "  mov $1000000000, %r8d",
        "  div %r8",
        "  mov %rax, (%rsi)",
        "  mov %rdx, 8(%rsi)",
        "  xor %eax, %eax",
        ".Lft_done:",
        "  ret",
        "  .balign 8",
        ".globl ft_stub_base",
        ".hidden ft_stub_base",
        "ft_stub_base:",
        ".Lft_base: .quad 0",
        ".globl ft_stub_factor",
        ".hidden ft_stub_factor",
        "ft_stub_factor:",
        ".Lft_factor: .quad 0",
        ".globl ft_stub_end",
        ".hidden ft_stub_end",
        "ft_stub_end:",
        ".popsection",
        options(att_syntax)
    );
}

#[cfg(target_arch = "aarch64")]
mod imp {
    pub const AUDIT_ARCH: u32 = 0xC000_00B7; // AUDIT_ARCH_AARCH64
    pub const VDSO_CLOCK_GETTIME: &str = "__kernel_clock_gettime";
    pub const SYSCALL_INSN: &[u8] = &[0x01, 0x00, 0x00, 0xd4]; // svc #0

    /// `struct user_pt_regs` (x0..x30, sp, pc, pstate), as words.
    pub type Regs = [u64; 34];
    pub const ARGS: [usize; 6] = [0, 1, 2, 3, 4, 5];
    pub const NR: usize = 8;
    pub const RET: usize = 0;
    pub const PC: usize = 32;
    pub const ORIG_NR: Option<usize> = None;

    pub const JUMP_LEN: usize = 16;

    /// `ldr x16, #8; br x16; .quad target`, which reaches any address.
    pub fn jump(_from: u64, target: u64) -> Option<Vec<u8>> {
        let ldr_br = [0x5800_0050u32.to_le_bytes(), 0xd61f_0200u32.to_le_bytes()];
        Some([ldr_br.as_flattened(), &target.to_le_bytes()].concat())
    }

    /// Where to map the stub: anywhere.
    pub fn stub_addresses(_start: u64, _end: u64) -> Vec<u64> {
        vec![0]
    }

    // AAPCS64: clockid in x0, struct timespec * in x1, result in x0.
    core::arch::global_asm!(
        ".pushsection .text",
        ".balign 16",
        ".globl ft_stub_start",
        ".hidden ft_stub_start",
        "ft_stub_start:",
        "  mov x9, x0",
        "  mov x8, #113", // __NR_clock_gettime
        "  svc #0",
        "  cbnz x0, .Lft_done",
        "  cmp w9, #1", // CLOCK_MONOTONIC
        "  b.ne .Lft_done",
        "  ldp x11, x12, [x1]",
        "  ldr x13, .Lft_billion",
        "  madd x11, x11, x13, x12", // x11 = now in ns
        "  ldr x14, .Lft_base",
        "  sub x11, x11, x14",
        "  ldr x15, .Lft_factor",
        "  mul x11, x11, x15",
        "  add x11, x11, x14", // x11 = base + (now - base) * factor
        "  udiv x12, x11, x13",
        "  msub x11, x12, x13, x11",
        "  stp x12, x11, [x1]",
        "  mov x0, #0",
        ".Lft_done:",
        "  ret",
        "  .balign 8",
        ".Lft_billion: .quad 1000000000",
        ".globl ft_stub_base",
        ".hidden ft_stub_base",
        "ft_stub_base:",
        ".Lft_base: .quad 0",
        ".globl ft_stub_factor",
        ".hidden ft_stub_factor",
        "ft_stub_factor:",
        ".Lft_factor: .quad 0",
        ".globl ft_stub_end",
        ".hidden ft_stub_end",
        "ft_stub_end:",
        ".popsection",
    );
}

extern "C" {
    static ft_stub_start: u8;
    static ft_stub_base: u8;
    static ft_stub_factor: u8;
    static ft_stub_end: u8;
}

/// The stub's code, with its constants filled in: `base` is a CLOCK_MONOTONIC
/// reading in ns, from which the stub's clock runs `factor` times faster.
pub fn stub(base: i64, factor: i64) -> Vec<u8> {
    let start = &raw const ft_stub_start;
    let at = |p: *const u8| p as usize - start as usize;
    let len = at(&raw const ft_stub_end);
    let mut code = vec![0; len];
    // SAFETY: the stub runs from ft_stub_start to ft_stub_end, in our own text.
    unsafe { std::ptr::copy_nonoverlapping(start, code.as_mut_ptr(), len) };
    for (sym, value) in [
        (&raw const ft_stub_base, base),
        (&raw const ft_stub_factor, factor),
    ] {
        code[at(sym)..at(sym) + 8].copy_from_slice(&value.to_le_bytes());
    }
    code
}

#[cfg(test)]
mod tests {
    use super::*;
    use libc::{clockid_t, timespec, CLOCK_MONOTONIC, CLOCK_REALTIME};

    type ClockGettime = unsafe extern "C" fn(clockid_t, *mut timespec) -> libc::c_int;

    /// Calls `f` (the real clock_gettime when None) and returns its result.
    fn now(f: Option<ClockGettime>, clock: clockid_t) -> (i32, i64) {
        let mut ts = timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: ts is a valid timespec, and f has clock_gettime's signature.
        let rc = unsafe { f.unwrap_or(libc::clock_gettime)(clock, &mut ts) };
        (rc, ts.tv_sec * 1_000_000_000 + ts.tv_nsec)
    }

    /// Runs the stub from an executable page of our own, as the tracee would.
    fn with_stub(base: i64, factor: i64, test: impl FnOnce(ClockGettime)) {
        let code = stub(base, factor);
        // SAFETY: maps a fresh page, copies the stub in and makes it executable.
        unsafe {
            let (rw, rx) = (
                libc::PROT_READ | libc::PROT_WRITE,
                libc::PROT_READ | libc::PROT_EXEC,
            );
            let page = libc::mmap(
                std::ptr::null_mut(),
                4096,
                rw,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
                -1,
                0,
            );
            assert_ne!(page, libc::MAP_FAILED);
            std::ptr::copy_nonoverlapping(code.as_ptr(), page.cast(), code.len());
            assert_eq!(libc::mprotect(page, 4096, rx), 0);
            test(std::mem::transmute::<*mut libc::c_void, ClockGettime>(page));
            libc::munmap(page, 4096);
        }
    }

    #[test]
    fn stub_runs_the_monotonic_clock_faster_from_base() {
        let base = now(None, CLOCK_MONOTONIC).1;
        with_stub(base, 10, |f| {
            std::thread::sleep(std::time::Duration::from_millis(200));
            let (rc, t) = now(Some(f), CLOCK_MONOTONIC);
            let real = now(None, CLOCK_MONOTONIC).1 - base;
            assert_eq!(rc, 0);
            assert!(
                t - base >= 2_000_000_000 && t - base <= real * 10,
                "{}ns, {real}ns real",
                t - base
            );
        });
    }

    #[test]
    fn jump_reaches_the_stub_from_another_page() {
        let base = now(None, CLOCK_MONOTONIC).1;
        with_stub(base, 1, |f| {
            let target = f as usize as u64;
            for at in stub_addresses(target, target + 4096) {
                // SAFETY: maps a fresh page, never over another, puts the jump
                // in it and calls that as the function it jumps to.
                unsafe {
                    let fixed = if at == 0 {
                        0
                    } else {
                        libc::MAP_FIXED_NOREPLACE
                    };
                    let page = libc::mmap(
                        at as *mut libc::c_void,
                        4096,
                        libc::PROT_READ | libc::PROT_WRITE,
                        libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | fixed,
                        -1,
                        0,
                    );
                    if page == libc::MAP_FAILED {
                        continue; // taken, or past the end of the address space
                    }
                    let code = jump(page as u64, target).expect("too far");
                    assert_eq!(code.len(), JUMP_LEN);
                    std::ptr::copy_nonoverlapping(code.as_ptr(), page.cast(), code.len());
                    let rx = libc::PROT_READ | libc::PROT_EXEC;
                    assert_eq!(libc::mprotect(page, 4096, rx), 0);
                    let jumped = std::mem::transmute::<*mut libc::c_void, ClockGettime>(page);
                    let (rc, t) = now(Some(jumped), CLOCK_MONOTONIC);
                    libc::munmap(page, 4096);
                    assert!(rc == 0 && t >= base);
                    return;
                }
            }
            panic!("no page near the stub");
        });
    }

    #[cfg(target_arch = "x86_64")]
    #[test]
    fn jump_is_relative_and_refuses_what_it_cannot_reach() {
        let from = 0x7fff_0000_0000;
        assert_eq!(jump(from, from + 5), Some(vec![0xe9, 0, 0, 0, 0]));
        assert_eq!(jump(from, from), Some(vec![0xe9, 0xfb, 0xff, 0xff, 0xff]));
        assert!(jump(from, from + (1 << 31)).is_some());
        assert_eq!(jump(from, from + (1 << 31) + 5), None);
        assert_eq!(jump(from, from - (1 << 31)), None);
    }

    #[test]
    fn stub_passes_other_clocks_and_errors_through() {
        with_stub(
            now(None, CLOCK_MONOTONIC).1 - 3_600_000_000_000,
            1000,
            |f| {
                let (before, (rc, t)) = (now(None, CLOCK_REALTIME).1, now(Some(f), CLOCK_REALTIME));
                assert!(rc == 0 && t >= before && t - before < 1_000_000_000);
                assert_eq!(now(Some(f), 12345).0, -libc::EINVAL);
            },
        );
    }
}
