//! Finding a function in the in-memory image of a vDSO.

fn int<const N: usize>(img: &[u8], at: u64) -> Option<u64> {
    let at = usize::try_from(at).ok()?;
    let mut word = [0; 8];
    word[..N].copy_from_slice(img.get(at..at.checked_add(N)?)?);
    Some(u64::from_le_bytes(word))
}

/// The offset in the image and the size of the dynamic function `name`.
pub fn find_symbol(img: &[u8], name: &str) -> Option<(u64, u64)> {
    const PT_LOAD: u64 = 1;
    const SHT_DYNSYM: u64 = 11;
    const STT_FUNC: u64 = 2;
    if !img.starts_with(b"\x7fELF\x02") {
        return None; // not a 64-bit ELF image
    }
    let (phoff, shoff) = (int::<8>(img, 32)?, int::<8>(img, 40)?);
    let (phnum, shnum) = (int::<2>(img, 56)?, int::<2>(img, 60)?);

    // Symbol values are link-time addresses; map them to image offsets.
    let load = (0..phnum)
        .map(|i| phoff + i * 56)
        .find(|&ph| int::<4>(img, ph) == Some(PT_LOAD))?;
    let bias = int::<8>(img, load + 16)?.wrapping_sub(int::<8>(img, load + 8)?);

    let section = |i: u64| shoff + i * 64;
    for sh in (0..shnum).map(section) {
        let link = int::<4>(img, sh + 40)?;
        if int::<4>(img, sh + 4)? != SHT_DYNSYM || link >= shnum {
            continue;
        }
        let (syms, syms_size) = (int::<8>(img, sh + 24)?, int::<8>(img, sh + 32)?);
        let strs_at = usize::try_from(int::<8>(img, section(link) + 24)?).ok()?;
        let strs = img.get(strs_at..)?;
        for sym in (0..syms_size / 24).map(|j| syms + j * 24) {
            if int::<1>(img, sym + 4)? & 0xf != STT_FUNC {
                continue;
            }
            let sym_name = strs.get(int::<4>(img, sym)? as usize..);
            if sym_name.and_then(|s| s.split(|&b| b == 0).next()) == Some(name.as_bytes()) {
                let off = int::<8>(img, sym + 8)?.checked_sub(bias)?;
                return (off < img.len() as u64).then_some((off, int::<8>(img, sym + 16)?));
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::arch::{jump, VDSO_CLOCK_GETTIME};

    #[test]
    fn finds_clock_gettime_in_our_own_vdso_and_it_works() {
        let (start, end) = crate::trace::vdso(std::process::id() as i32).expect("no vDSO");
        // SAFETY: our own vDSO stays mapped, readable, for the process's life.
        let vdso =
            unsafe { std::slice::from_raw_parts(start as *const u8, (end - start) as usize) };

        let (off, size) = find_symbol(vdso, VDSO_CLOCK_GETTIME).expect("symbol");
        assert!(size as usize >= jump(0).len(), "{size} bytes");
        type ClockGettime = unsafe extern "C" fn(libc::clockid_t, *mut libc::timespec) -> i32;
        let mut ts = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: the symbol is the vDSO's clock_gettime.
        let rc = unsafe {
            let f: ClockGettime = std::mem::transmute(vdso.as_ptr().add(off as usize));
            f(libc::CLOCK_REALTIME, &mut ts)
        };
        assert_eq!(rc, 0);
        assert!(ts.tv_sec > 1_700_000_000);

        assert_eq!(find_symbol(vdso, "no_such_function"), None);
        assert_eq!(find_symbol(&vdso[..100], VDSO_CLOCK_GETTIME), None);
        assert_eq!(find_symbol(b"not an ELF image", "x"), None);
    }
}
