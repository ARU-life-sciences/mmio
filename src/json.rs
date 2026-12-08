//! Hand-written JSON output (no serde: every mm* tool pays for mmio's compile time).

use std::ffi::OsStr;
use std::fmt::Write as _;

/// Append `s` as a JSON string. Quotes, backslashes, every control character (U+0000 to U+001F,
/// U+007F) and the characters some readers take as line breaks (U+0085, U+2028, U+2029, which
/// Python's `str.splitlines()` splits on) are escaped, so the result stays on one line of a TSV,
/// SAM or VCF header for any reader. Other characters are written as UTF-8.
pub(crate) fn push_str(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20
                || matches!(c, '\u{7f}' | '\u{85}' | '\u{2028}' | '\u{2029}') =>
            {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// Append an OS string (a path or an argument). One that is not valid UTF-8 is written lossily
/// (U+FFFD for each bad sequence) and sets `lossy`, so the record can say so.
pub(crate) fn push_os(out: &mut String, s: &OsStr, lossy: &mut bool) {
    match s.to_str() {
        Some(t) => push_str(out, t),
        None => {
            *lossy = true;
            push_str(out, &s.to_string_lossy());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn esc(s: &str) -> String {
        let mut o = String::new();
        push_str(&mut o, s);
        o
    }

    #[test]
    fn plain_and_unicode_pass_through() {
        assert_eq!(esc(""), r#""""#);
        assert_eq!(esc("x.bed"), r#""x.bed""#);
        assert_eq!(esc("Ätna/µ/日本/🧬"), "\"Ätna/µ/日本/🧬\"");
        assert_eq!(esc("a b/c'd"), r#""a b/c'd""#);
    }

    #[test]
    fn quotes_backslashes_and_short_escapes() {
        assert_eq!(esc(r#"say "hi""#), r#""say \"hi\"""#);
        assert_eq!(esc(r"C:\dir\"), r#""C:\\dir\\""#);
        assert_eq!(esc("a\tb\nc\rd\u{8}e\u{c}f"), r#""a\tb\nc\rd\be\ff""#);
    }

    #[test]
    fn every_control_character_is_escaped() {
        for b in (0u8..0x20).chain([0x7f]) {
            let s = esc(&(b as char).to_string());
            assert!(
                s.bytes().all(|c| c >= 0x20 && c != 0x7f),
                "raw control byte {b:#x} in {s}"
            );
        }
        assert_eq!(
            esc("\u{0}\u{1}\u{1f}\u{7f}"),
            r#""\u0000\u0001\u001f\u007f""#
        );
    }

    /// Review finding CR-11: U+0085, U+2028 and U+2029 split lines in Python's splitlines().
    #[test]
    fn cr11_unicode_line_separators_are_escaped() {
        let s = esc("a\u{85}b\u{2028}c\u{2029}d");
        assert_eq!(s, r#""a\u0085b\u2028c\u2029d""#);
        assert_eq!(s.lines().count(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn non_utf8_is_lossy_and_flagged() {
        use std::os::unix::ffi::OsStrExt;
        let mut o = String::new();
        let mut lossy = false;
        push_os(&mut o, OsStr::new("ok"), &mut lossy);
        assert!(!lossy);
        push_os(&mut o, OsStr::from_bytes(b"bad\xff.bed"), &mut lossy);
        assert!(lossy);
        assert_eq!(o, "\"ok\"\"bad\u{fffd}.bed\"");
    }
}
