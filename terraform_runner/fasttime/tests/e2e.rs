//! Runs this test binary under fasttime as a probe that waits the ways Go
//! does, and checks how long the waits take. The probe is a copy of it named
//! as a provider binary, terraform-provider-probe_v1.0.0.
//!
//! Without the libtest harness: a probe run is this binary with
//! FASTTIME_TEST_PROBE set, so the harness's own threads are never traced.

use std::os::unix::process::ExitStatusExt;
use std::process::{Command, Output};
use std::time::{Duration, Instant, SystemTime};

const PROBE: &str = "FASTTIME_TEST_PROBE";
/// How long each probe waits, on its own clock.
const WAIT_MS: u128 = 2000;

fn main() {
    if let Ok(probe) = std::env::var(PROBE) {
        return run_probe(&probe);
    }
    let tests: [(&str, fn()); 4] = [
        ("matching processes wait shorter", sped_up),
        ("others run at normal speed", normal_speed),
        (
            "exit codes and signals pass through",
            exit_codes_and_signals,
        ),
        ("SIGPIPE is not ignored in the command", sigpipe_default),
    ];
    for (name, test) in tests {
        eprint!("test {name} ... ");
        test();
        eprintln!("ok");
    }
}

/// Waits `WAIT_MS` in a way Go does, then prints the wall time it took and the
/// time on the process's own monotonic clock.
fn run_probe(probe: &str) {
    fn futex_wait() {
        let word = 0u32;
        let ts = libc::timespec {
            tv_sec: WAIT_MS as i64 / 1000,
            tv_nsec: 0,
        };
        let op = libc::FUTEX_WAIT | libc::FUTEX_PRIVATE_FLAG;
        // SAFETY: waits on a word of ours that nobody changes, until the timeout.
        assert_eq!(
            unsafe { libc::syscall(libc::SYS_futex, &word, op, 0, &ts) },
            -1
        );
    }
    fn epoll_wait() {
        let mut event = libc::epoll_event { events: 0, u64: 0 };
        // SAFETY: waits on an empty epoll set of ours until the timeout.
        let rc = unsafe {
            let ep = libc::epoll_create1(0);
            let null = std::ptr::null::<libc::sigset_t>();
            libc::syscall(
                libc::SYS_epoll_pwait,
                ep,
                &mut event,
                1,
                WAIT_MS as i32,
                null,
                8,
            )
        };
        assert_eq!(rc, 0);
    }
    let (wall, mono) = (SystemTime::now(), Instant::now());
    match probe {
        "futex" => futex_wait(),
        "epoll" => epoll_wait(),
        "thread" => std::thread::spawn(futex_wait).join().unwrap(),
        other => panic!("unknown probe {other}"),
    }
    println!(
        "{} {}",
        wall.elapsed().unwrap().as_millis(),
        mono.elapsed().as_millis()
    );
}

const SPEEDUP: &str = "INFRAWEAVE_LOCAL_SPEEDUP";

/// fasttime, speeding up by `factor` a provider that is never run: traced
/// above 1, and running the command directly at 0 or 1.
fn fasttime(factor: &str) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_fasttime"));
    cmd.env(SPEEDUP, format!("none={factor}"))
        .env_remove("FASTTIME_DEBUG");
    cmd
}

/// This binary, copied as a provider binary (/proc/PID/exe sees through links).
fn provider_probe() -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("fasttime-e2e-{}", std::process::id()));
    let probe = dir.join("terraform-provider-probe_v1.0.0");
    if !probe.exists() {
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::copy(std::env::current_exe().unwrap(), &probe).unwrap();
    }
    probe
}

/// Runs a probe; returns its stderr, wall time and monotonic time.
fn probe(kind: &str, factor: &str, matching: bool) -> (String, u128, u128) {
    let exe = provider_probe();
    let mut cmd = fasttime(factor);
    if matching {
        // One provider of several, as `local up --speedup` passes them.
        cmd.env(SPEEDUP, format!("none=5,probe={factor}"));
    }
    let out = cmd
        .arg(&exe)
        .env(PROBE, kind)
        .env("FASTTIME_DEBUG", "1")
        .output()
        .unwrap();
    assert!(out.status.success(), "{kind}: {out:?}");
    let stdout = String::from_utf8(out.stdout).unwrap();
    let times: Vec<u128> = stdout
        .split_whitespace()
        .map(|t| t.parse().unwrap())
        .collect();
    (String::from_utf8(out.stderr).unwrap(), times[0], times[1])
}

/// At 10x, a 2s wait takes about 0.2s and still reads as 2s on the process's
/// own clock: a thread's too, since threads inherit being sped up.
fn sped_up() {
    for kind in ["futex", "epoll", "thread"] {
        let (stderr, wall, mono) = probe(kind, "10", true);
        let msg = format!("{kind}: wall {wall}ms, monotonic {mono}ms, {stderr}");
        assert!(
            wall < WAIT_MS / 2 && (WAIT_MS - 10..4 * WAIT_MS).contains(&mono),
            "{msg}"
        );
        assert!(
            stderr.contains("fasttime: speeding up pid ") && stderr.contains(" 10x"),
            "{msg}"
        );
    }
}

/// Processes that don't match, and every process at factor 0 or 1.
fn normal_speed() {
    for (factor, matching) in [("10", false), ("1", true), ("0", true)] {
        let (stderr, wall, mono) = probe("futex", factor, matching);
        let msg = format!("factor {factor}: wall {wall}ms, monotonic {mono}ms, {stderr}");
        assert!(
            wall >= WAIT_MS - 10 && mono.abs_diff(wall) < 100 && stderr.is_empty(),
            "{msg}"
        );
    }
}

fn exit_codes_and_signals() {
    let sh = |factor: &str, script: &str| {
        fasttime(factor)
            .args(["sh", "-c", script])
            .status()
            .unwrap()
    };
    for factor in ["1", "10"] {
        assert_eq!(sh(factor, "exit 7").code(), Some(7), "factor {factor}");
        let out = fasttime(factor).arg("no-such-command").output().unwrap();
        assert_eq!(out.status.code(), Some(127), "factor {factor}");
    }
    // Traced, a command killed by a signal exits 128 + the signal, as from a
    // shell; at factor 1 fasttime is the command, so it dies of the signal.
    assert_eq!(sh("10", "kill -TERM $$").code(), Some(143));
    assert_eq!(sh("1", "kill -TERM $$").signal(), Some(libc::SIGTERM));
    // Invalid entries: a factor out of range, or none.
    let invalid = |speedup: &str| {
        let mut cmd = fasttime("1");
        let out = cmd.env(SPEEDUP, speedup).arg("true").output().unwrap();
        out.status.code()
    };
    assert_eq!((invalid("aws=101"), invalid("aws")), (Some(2), Some(2)));

    // A signal sent to fasttime reaches the command.
    let mut child = fasttime("10")
        .args(["sh", "-c", "exec sleep 30"])
        .spawn()
        .unwrap();
    std::thread::sleep(Duration::from_millis(300));
    // SAFETY: signals our own child.
    unsafe { libc::kill(child.id() as i32, libc::SIGTERM) };
    let started = Instant::now();
    assert_eq!(child.wait().unwrap().code(), Some(143));
    assert!(started.elapsed() < Duration::from_secs(5));
}

/// The Rust runtime ignores SIGPIPE; fasttime must not pass that on.
fn sigpipe_default() {
    for factor in ["1", "10"] {
        let Output { stdout, .. } = fasttime(factor)
            .args(["cat", "/proc/self/status"])
            .output()
            .unwrap();
        let status = String::from_utf8(stdout).unwrap();
        let ignored = status
            .lines()
            .find_map(|l| l.strip_prefix("SigIgn:"))
            .unwrap();
        let mask = u64::from_str_radix(ignored.trim(), 16).unwrap();
        assert_eq!(
            mask & 1 << (libc::SIGPIPE - 1),
            0,
            "factor {factor}: SigIgn {ignored}"
        );
    }
}
