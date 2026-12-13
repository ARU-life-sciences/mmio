//! Number formats for run logs, the same in every mm* tool: `12.4 GB`, `1.21 G`, `5m10s`,
//! `52 MB/s`.
//!
//! ```
//! use mmio::log::{fmt, Unit};
//! use std::time::Duration;
//! assert_eq!(fmt::bytes(12_400_000_000), "12.4 GB");
//! assert_eq!(fmt::count(1_210_000_000), "1.21 G");
//! assert_eq!(fmt::duration(Duration::from_secs(310)), "5m10s");
//! assert_eq!(fmt::rate(52_000_000, Duration::from_secs(1), Unit::Bytes), "52 MB/s");
//! assert_eq!(fmt::hms(Duration::from_secs(90)), "0:01:30");
//! ```
//!
//! Units are decimal (1 GB = 10⁹ bytes, 1 G = 10⁹), as sequencing yields are given.

use super::Unit;
use std::time::Duration;

const PREFIX: [&str; 7] = ["", "k", "M", "G", "T", "P", "E"];

/// Bytes: `512 B`, `4.7 GB`, `12.4 GB`, `123 MB`. One decimal below 100, none from 100 up.
pub fn bytes(n: u64) -> String {
    if n < 1000 {
        return format!("{n} B");
    }
    let (v, p) = scaled(n as f64, |v| usize::from(v < 100.0));
    format!("{v} {p}B")
}

/// A count with three significant digits: `999`, `1.21 G`, `12.4 M`, `123 k`.
pub fn count(n: u64) -> String {
    if n < 1000 {
        return n.to_string();
    }
    let (v, p) = scaled(n as f64, three_digits);
    format!("{v} {p}")
}

/// `n` over `over` per second: `52 MB/s`, `4.7 MB/s` (bytes: no decimals from 10 up), or for a
/// [`Unit::Count`] `3.41 M reads/s`. A zero duration gives `-`.
pub fn rate(n: u64, over: Duration, unit: Unit) -> String {
    let secs = over.as_secs_f64();
    if secs <= 0.0 {
        return "-".to_string();
    }
    let x = n as f64 / secs;
    match unit {
        Unit::Bytes if under_1000(x) => format!("{} B/s", plain(x)),
        Unit::Bytes => {
            let (v, p) = scaled(x, |v| usize::from(v < 10.0));
            format!("{v} {p}B/s")
        }
        Unit::Count(noun) => {
            let v = if under_1000(x) {
                plain(x)
            } else {
                let (v, p) = scaled(x, three_digits);
                format!("{v} {p}")
            };
            match noun {
                "" => format!("{v}/s"),
                _ => format!("{v} {noun}/s"),
            }
        }
    }
}

/// An amount in `unit`: [`bytes`], or [`count`] followed by the noun (`1.21 G reads`).
pub fn amount(n: u64, unit: Unit) -> String {
    match unit {
        Unit::Bytes => bytes(n),
        Unit::Count("") => count(n),
        Unit::Count(noun) => format!("{} {noun}", count(n)),
    }
}

/// A duration: `0.2s`, `12.3s`, `5m10s`, `3m02s`, `1h02m`, `2d03h`, rounded to its last digit.
pub fn duration(d: Duration) -> String {
    let s = d.as_secs_f64();
    let tenths = (s * 10.0).round() as u64;
    if tenths < 600 {
        return format!("{}.{}s", tenths / 10, tenths % 10);
    }
    let secs = s.round() as u64;
    if secs < 3600 {
        return format!("{}m{:02}s", secs / 60, secs % 60);
    }
    let mins = (s / 60.0).round() as u64;
    if mins < 24 * 60 {
        return format!("{}h{:02}m", mins / 60, mins % 60);
    }
    let hours = (s / 3600.0).round() as u64;
    format!("{}d{:02}h", hours / 24, hours % 24)
}

/// A time left, rounded so it doesn't promise more than it knows: to 5 s under a minute (at
/// least `5s`), 10 s under 10 minutes (`2m30s`), a minute under an hour (`23m`), 5 minutes under
/// a day (`1h20m`), else an hour (`2d03h`).
pub fn eta(d: Duration) -> String {
    // capped (at about 31,700 years) so the roundings below can't overflow: a huge total that
    // barely moves gives a time left of up to Duration::MAX
    let s = d.as_secs_f64().min(1e12);
    let r5 = ((s / 5.0).round() as u64 * 5).max(5);
    if r5 < 60 {
        return format!("{r5}s");
    }
    let r10 = (s / 10.0).round() as u64 * 10;
    if r10 < 600 {
        return format!("{}m{:02}s", r10 / 60, r10 % 60);
    }
    let m = (s / 60.0).round() as u64;
    if m < 60 {
        return format!("{m}m");
    }
    let m5 = (s / 300.0).round() as u64 * 5;
    if m5 < 24 * 60 {
        return format!("{}h{:02}m", m5 / 60, m5 % 60);
    }
    let h = (s / 3600.0).round() as u64;
    format!("{}d{:02}h", h / 24, h % 24)
}

/// Elapsed time as `h:mm:ss` (whole seconds, rounded down), for the `[0:01:30]` stamp. Hours
/// keep counting past a day: `26:00:05`.
pub fn hms(d: Duration) -> String {
    let s = d.as_secs();
    format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}

/// Seconds since 1970 as a UTC date and time, `YYYY-MM-DD HH:MM:SS`.
pub fn utc(secs: u64) -> String {
    let secs = i64::try_from(secs).unwrap_or(i64::MAX);
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // civil date from days since 1970-01-01 (Howard Hinnant's algorithm, as in cdet)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02}",
        rem / 3600,
        rem / 60 % 60,
        rem % 60
    )
}

/// `done` in the unit and with the decimals that `total` is shown with, and `total` itself:
/// `("4.7", "12.4 GB")`, so a progress line reads `4.7 of 12.4 GB`.
pub(crate) fn of_total(done: u64, total: u64, unit: Unit) -> (String, String) {
    let t = amount(total, unit);
    let (scale, decimals) = match unit {
        Unit::Bytes if total < 1000 => (1.0, 0),
        Unit::Count(_) if total < 1000 => (1.0, 0),
        Unit::Bytes => {
            let (s, _, d) = scale_of(total as f64, |v| usize::from(v < 100.0));
            (s, d)
        }
        Unit::Count(_) => {
            let (s, _, d) = scale_of(total as f64, three_digits);
            (s, d)
        }
    };
    (format!("{:.*}", decimals, done as f64 / scale), t)
}

/// Decimals for three significant digits.
fn three_digits(v: f64) -> usize {
    if v < 10.0 {
        2
    } else if v < 100.0 {
        1
    } else {
        0
    }
}

/// Whether `x` is shown without a prefix: under 1000 once rounded as [`plain`] shows it, so a
/// rate of 999.96 is `1.0 k`, not `1000`.
fn under_1000(x: f64) -> bool {
    round_to(x, 0) < 1000.0
}

/// A value under 1000 without a prefix: one decimal below 10, else none.
fn plain(x: f64) -> String {
    let d = usize::from(round_to(x, 1) < 10.0);
    format!("{:.*}", d, x)
}

fn round_to(v: f64, decimals: usize) -> f64 {
    let f = 10f64.powi(decimals as i32);
    (v * f).round() / f
}

/// `x` (at least 1000) as a number under 1000 with an SI prefix, with `decimals(v)` decimals.
/// The prefix is chosen after rounding, so 999.96 k shows as `1.00 M`, not `1000 k`.
fn scaled(x: f64, decimals: fn(f64) -> usize) -> (String, &'static str) {
    let (scale, e, d) = scale_of(x, decimals);
    (format!("{:.*}", d, x / scale), PREFIX[e])
}

/// The power of 1000 (as a value and as an index into `PREFIX`) and the number of decimals that
/// [`scaled`] shows `x` with.
fn scale_of(x: f64, decimals: fn(f64) -> usize) -> (f64, usize, usize) {
    let mut e = 0;
    let mut scale = 1.0;
    while x / scale >= 1000.0 && e < PREFIX.len() - 1 {
        scale *= 1000.0;
        e += 1;
    }
    loop {
        let v = x / scale;
        let r = round_to(v, decimals(v));
        if r >= 1000.0 && e < PREFIX.len() - 1 {
            scale *= 1000.0;
            e += 1;
            continue;
        }
        // 99.96 rounds to 100.0, which is shown with the decimals of 100
        return (scale, e, decimals(r));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: fn(u64) -> Duration = Duration::from_secs;

    /// Review 2: the rounding in `eta` overflowed (a panic in debug builds) for a time left near
    /// Duration::MAX, which `bar_text` passes for a huge total that barely moves.
    #[test]
    fn eta_of_a_huge_time_left_does_not_overflow() {
        for d in [Duration::MAX, S(u64::MAX), S(u64::MAX / 4), S(1 << 62)] {
            assert!(eta(d).ends_with('h'), "{d:?}");
        }
        assert_eq!(eta(S(1_000_000_000_000)), eta(Duration::MAX));
    }

    /// Review 2: rates just under 1000 rounded up to `1000 B/s` instead of taking the prefix.
    #[test]
    fn rate_just_under_1000_takes_the_prefix() {
        let s = S(100);
        assert_eq!(rate(99_996, s, Unit::Bytes), "1.0 kB/s");
        assert_eq!(rate(99_996, s, Unit::Count("reads")), "1.00 k reads/s");
        assert_eq!(rate(99_996, s, Unit::Count("")), "1.00 k/s");
        assert_eq!(rate(99_940, s, Unit::Bytes), "999 B/s");
        assert_eq!(rate(99_940, s, Unit::Count("")), "999/s");
        assert_eq!(rate(999, S(1), Unit::Bytes), "999 B/s");
    }

    #[test]
    fn bytes_formats() {
        assert_eq!(bytes(0), "0 B");
        assert_eq!(bytes(999), "999 B");
        assert_eq!(bytes(1000), "1.0 kB");
        assert_eq!(bytes(4_700_000_000), "4.7 GB");
        assert_eq!(bytes(12_400_000_000), "12.4 GB");
        assert_eq!(bytes(99_940_000), "99.9 MB");
        assert_eq!(bytes(99_960_000), "100 MB");
        assert_eq!(bytes(123_456_789), "123 MB");
        assert_eq!(bytes(999_499_999), "999 MB");
        assert_eq!(bytes(999_500_000), "1.0 GB");
        assert_eq!(bytes(3_100_000_000_000), "3.1 TB");
        assert_eq!(bytes(u64::MAX), "18.4 EB");
    }

    #[test]
    fn count_formats() {
        assert_eq!(count(0), "0");
        assert_eq!(count(999), "999");
        assert_eq!(count(1000), "1.00 k");
        assert_eq!(count(1_210_000_000), "1.21 G");
        assert_eq!(count(12_400_000), "12.4 M");
        assert_eq!(count(123_400), "123 k");
        assert_eq!(count(9_996), "10.0 k");
        assert_eq!(count(999_500), "1.00 M");
        assert_eq!(
            amount(1_210_000_000, Unit::Count("k-mers")),
            "1.21 G k-mers"
        );
        assert_eq!(amount(5, Unit::Count("")), "5");
        assert_eq!(amount(5, Unit::Bytes), "5 B");
    }

    #[test]
    fn rate_formats() {
        let b = Unit::Bytes;
        assert_eq!(rate(52_000_000, S(1), b), "52 MB/s");
        assert_eq!(rate(65_400_000 * 190, S(190), b), "65 MB/s");
        assert_eq!(rate(4_700_000, S(1), b), "4.7 MB/s");
        assert_eq!(rate(9_960_000, S(1), b), "10 MB/s");
        assert_eq!(rate(650_000, S(1), b), "650 kB/s");
        assert_eq!(rate(512, S(1), b), "512 B/s");
        assert_eq!(rate(5, S(2), b), "2.5 B/s");
        assert_eq!(rate(1, Duration::ZERO, b), "-");
        assert_eq!(
            rate(3_410_000, S(1), Unit::Count("reads")),
            "3.41 M reads/s"
        );
        assert_eq!(rate(52_000, S(1), Unit::Count("")), "52.0 k/s");
        assert_eq!(rate(512, S(1), Unit::Count("")), "512/s");
        assert_eq!(rate(1, S(2), Unit::Count("files")), "0.5 files/s");
    }

    #[test]
    fn duration_formats() {
        let ms = Duration::from_millis;
        assert_eq!(duration(Duration::ZERO), "0.0s");
        assert_eq!(duration(ms(210)), "0.2s");
        assert_eq!(duration(ms(12_340)), "12.3s");
        assert_eq!(duration(ms(59_940)), "59.9s");
        assert_eq!(duration(ms(59_960)), "1m00s");
        assert_eq!(duration(S(182)), "3m02s");
        assert_eq!(duration(S(310)), "5m10s");
        assert_eq!(duration(ms(3_599_400)), "59m59s");
        assert_eq!(duration(ms(3_599_600)), "1h00m");
        assert_eq!(duration(S(3720)), "1h02m");
        assert_eq!(duration(S(86_369)), "23h59m");
        assert_eq!(duration(S(86_370)), "1d00h");
        assert_eq!(duration(S(2 * 86_400 + 3 * 3600)), "2d03h");
    }

    #[test]
    fn eta_rounding() {
        assert_eq!(eta(Duration::ZERO), "5s");
        assert_eq!(eta(S(2)), "5s");
        assert_eq!(eta(S(23)), "25s");
        assert_eq!(eta(Duration::from_millis(57_400)), "55s");
        assert_eq!(eta(Duration::from_millis(57_500)), "1m00s");
        assert_eq!(eta(S(148)), "2m30s");
        assert_eq!(eta(S(594)), "9m50s");
        assert_eq!(eta(S(595)), "10m");
        assert_eq!(eta(S(23 * 60 + 20)), "23m");
        assert_eq!(eta(S(3569)), "59m");
        assert_eq!(eta(S(3570)), "1h00m");
        assert_eq!(eta(S(4790)), "1h20m");
        assert_eq!(eta(S(86_249)), "23h55m");
        assert_eq!(eta(S(86_250)), "1d00h");
        assert_eq!(eta(S(27 * 3600)), "1d03h");
    }

    #[test]
    fn hms_past_a_day() {
        assert_eq!(hms(Duration::ZERO), "0:00:00");
        assert_eq!(hms(Duration::from_millis(1999)), "0:00:01");
        assert_eq!(hms(S(90)), "0:01:30");
        assert_eq!(hms(S(3600 + 2 * 60 + 3)), "1:02:03");
        assert_eq!(hms(S(26 * 3600 + 5)), "26:00:05");
        assert_eq!(hms(S(200 * 3600)), "200:00:00");
    }

    #[test]
    fn utc_dates() {
        assert_eq!(utc(0), "1970-01-01 00:00:00");
        assert_eq!(utc(951_782_400), "2000-02-29 00:00:00");
        assert_eq!(utc(1_796_211_727), "2026-12-02 11:42:07");
    }

    #[test]
    fn done_is_shown_in_the_unit_of_the_total() {
        let b = Unit::Bytes;
        let of = |d, t, u| {
            let (d, t) = of_total(d, t, u);
            format!("{d} of {t}")
        };
        assert_eq!(of(4_700_000_000, 12_400_000_000, b), "4.7 of 12.4 GB");
        assert_eq!(of(500_000_000, 12_400_000_000, b), "0.5 of 12.4 GB");
        assert_eq!(of(450_000_000_000, 512_000_000_000, b), "450 of 512 GB");
        assert_eq!(of(300, 1000, b), "0.3 of 1.0 kB");
        assert_eq!(of(300, 999, b), "300 of 999 B");
        assert_eq!(
            of(470_000_000, 1_210_000_000, Unit::Count("reads")),
            "0.47 of 1.21 G reads"
        );
        assert_eq!(of(7, 12, Unit::Count("files")), "7 of 12 files");
    }
}
