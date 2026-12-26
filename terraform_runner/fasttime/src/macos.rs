//! Runs the command with the preload library, which is how its providers are
//! sped up on macOS.

use crate::exec;
use std::env;
use std::ffi::CString;

const LIBRARY: &str = "libfasttime_preload.dylib";
const INSERT: &str = "DYLD_INSERT_LIBRARIES";

/// Becomes the command. The library, next to this binary, reads
/// INFRAWEAVE_LOCAL_SPEEDUP itself, in every process that inherits the
/// environment. macOS drops the variable in its own programs (/bin/sh), so a
/// command must not go through a script to start its providers.
pub fn run_sped_up(argv: &[CString], _rules: Vec<(Vec<u8>, u32)>) -> i32 {
    let library = env::current_exe().map(|exe| exe.with_file_name(LIBRARY));
    match library {
        Ok(library) if library.exists() => {
            let mut libraries = library.into_os_string();
            if let Some(others) = env::var_os(INSERT).filter(|v| !v.is_empty()) {
                libraries.push(":");
                libraries.push(others);
            }
            env::set_var(INSERT, libraries);
        }
        _ => warn!("no {LIBRARY} next to this binary; running at normal speed"),
    }
    exec(argv)
}
