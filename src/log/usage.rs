//! CPU time and peak memory of this process, for the run summary.
//!
//! This is the only module of mmio with `unsafe` code: one `getrusage(RUSAGE_SELF)` call. The
//! crate denies `unsafe_code` everywhere else, and a test (`unsafe_only_in_usage_rs` in
//! src/log/mod.rs) checks that no other file opts out.

use std::time::Duration;

/// What the run used so far.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Usage {
    /// User plus system CPU time, over all threads.
    pub cpu: Duration,
    /// Peak resident memory, in bytes.
    pub peak: u64,
}

/// CPU time and peak memory, or `None` where they are not available (not Unix).
#[cfg(unix)]
pub(crate) fn usage() -> Option<Usage> {
    let ru = getrusage_self()?;
    let tv = |t: libc::timeval| {
        Duration::from_secs(u64::try_from(t.tv_sec).unwrap_or(0))
            + Duration::from_micros(u64::try_from(t.tv_usec).unwrap_or(0))
    };
    Some(Usage {
        cpu: tv(ru.ru_utime) + tv(ru.ru_stime),
        peak: maxrss_bytes(u64::try_from(ru.ru_maxrss).unwrap_or(0)),
    })
}

#[cfg(not(unix))]
pub(crate) fn usage() -> Option<Usage> {
    None
}

/// `ru_maxrss` is in bytes on macOS (and Apple's other systems), in KiB on Linux and the BSDs.
#[cfg(unix)]
fn maxrss_bytes(v: u64) -> u64 {
    if cfg!(target_vendor = "apple") {
        v
    } else {
        v.saturating_mul(1024)
    }
}

#[cfg(unix)]
#[allow(unsafe_code)]
fn getrusage_self() -> Option<libc::rusage> {
    let mut ru = std::mem::MaybeUninit::<libc::rusage>::zeroed();
    // SAFETY: `ru.as_mut_ptr()` points to a writable `rusage` that lives past the call, which is
    // all getrusage needs; with RUSAGE_SELF it can only fail with EFAULT or EINVAL, neither
    // possible here, and it keeps no pointer.
    let rc = unsafe { libc::getrusage(libc::RUSAGE_SELF, ru.as_mut_ptr()) };
    // SAFETY: `rusage` is integer fields only, so the zeroed value is already valid, and on
    // success getrusage has filled it in.
    (rc == 0).then(|| unsafe { ru.assume_init() })
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// The handover's "getrusage units on each OS": after touching 64 MiB, peak memory is at
    /// least 64 MiB and far below 16 GiB. Reading KiB as bytes (Linux) gives 1/1024 of the true
    /// value and fails the floor; reading macOS bytes as KiB gives 1024x and fails the ceiling.
    #[test]
    fn peak_memory_is_in_bytes() {
        const N: usize = 64 << 20;
        let mut v = vec![0u8; N];
        for i in (0..N).step_by(4096) {
            v[i] = i as u8;
        }
        std::hint::black_box(&v);
        let u = usage().expect("getrusage");
        assert!(u.peak >= N as u64, "peak {} < {N}", u.peak);
        assert!(u.peak < 16 << 30, "peak {} >= 16 GiB", u.peak);
        drop(v);
        #[cfg(target_os = "linux")]
        {
            // independent check: /proc's VmHWM (kB) is the same high-water mark
            let s = std::fs::read_to_string("/proc/self/status").unwrap();
            let kb: u64 = s
                .lines()
                .find_map(|l| l.strip_prefix("VmHWM:"))
                .and_then(|v| v.trim().trim_end_matches("kB").trim().parse().ok())
                .unwrap();
            let after = usage().unwrap().peak;
            let hwm = kb * 1024;
            assert!(
                after.abs_diff(hwm) <= hwm / 10,
                "getrusage {after} vs VmHWM {hwm}"
            );
        }
    }

    #[test]
    fn cpu_time_grows_with_work() {
        let t0 = usage().unwrap().cpu;
        let start = std::time::Instant::now();
        let mut x = 0u64;
        // busy work (no sleep) until the CPU clock moves by 20 ms, or give up after 10 s
        while usage().unwrap().cpu < t0 + Duration::from_millis(20)
            && start.elapsed() < Duration::from_secs(10)
        {
            for i in 0..100_000u64 {
                x = x.wrapping_mul(6364136223846793005).wrapping_add(i);
            }
            std::hint::black_box(x);
        }
        assert!(usage().unwrap().cpu >= t0 + Duration::from_millis(20));
    }

    #[test]
    fn maxrss_units() {
        if cfg!(target_vendor = "apple") {
            assert_eq!(maxrss_bytes(4096), 4096);
        } else {
            assert_eq!(maxrss_bytes(4), 4096);
        }
        assert_eq!(maxrss_bytes(u64::MAX), u64::MAX);
    }
}
