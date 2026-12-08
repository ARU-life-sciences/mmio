//! SAM `@PG` lines, chained the way htslib's `sam_hdr_add_pg` chains them (as `samtools` does),
//! so samtools-style tooling reads an mm* program as one more step of the chain.
//!
//! htslib's rules, which `dev/samtools_pg.sh` checks against samtools itself:
//! - A chain end is an `@PG` that no other `@PG` names in `PP`, and that itself has a `PP` naming
//!   an existing line other than itself. One new line is added per chain end, with `PP` naming it.
//! - If there is no such end, the new line follows the last `@PG` that no other line names (for
//!   example the only `@PG` of an aligner). If every line is named (a cycle), it has no `PP`.
//! - `ID` is the program name if unused, else `NAME.1`, `NAME.2`, ... from one counter that starts
//!   at 1 and is shared by all the lines added in one call.
//! - Tags are written in htslib's order: `ID`, `PN`, `PP`, `VN`, `CL`.

use std::collections::HashSet;

struct Pg<'a> {
    id: &'a [u8],
    pp: Option<&'a [u8]>,
}

fn pg_lines_of(header: &[u8]) -> Vec<Pg<'_>> {
    let mut out = Vec::new();
    for line in header.split(|&b| b == b'\n') {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        let Some(rest) = line.strip_prefix(b"@PG\t") else {
            continue;
        };
        let (mut id, mut pp) = (None, None);
        for field in rest.split(|&b| b == b'\t') {
            if let Some(v) = field.strip_prefix(b"ID:") {
                id.get_or_insert(v);
            } else if let Some(v) = field.strip_prefix(b"PP:") {
                pp.get_or_insert(v);
            }
        }
        if let Some(id) = id {
            out.push(Pg { id, pp });
        }
    }
    out
}

/// The `@PG` lines to add to `header` for program `name`, each ending in `\n`.
pub(crate) fn pg_lines(header: &[u8], name: &str, version: &str, cl: &str) -> String {
    let name = &clean(name);
    let pgs = pg_lines_of(header);
    let index = |id: &[u8]| pgs.iter().position(|p| p.id == id);
    let n = pgs.len();
    let mut named = vec![false; n]; // some other line's PP names this one
    let mut linked = vec![false; n]; // this line's PP names another existing line
    for (i, p) in pgs.iter().enumerate() {
        let Some(j) = p.pp.and_then(index) else {
            continue;
        };
        if j != i {
            named[j] = true;
            linked[i] = true;
        }
    }
    let mut ends: Vec<usize> = (0..n).filter(|&i| !named[i] && linked[i]).collect();
    if ends.is_empty() {
        ends.extend((0..n).rev().find(|&i| !named[i]));
    }

    let mut used: HashSet<Vec<u8>> = pgs.iter().map(|p| p.id.to_vec()).collect();
    let mut counter = 1u64;
    let mut next_id = || {
        let id = if used.contains(name.as_bytes()) {
            loop {
                let c = format!("{name}.{counter}");
                counter += 1;
                if !used.contains(c.as_bytes()) {
                    break c;
                }
            }
        } else {
            name.to_string()
        };
        used.insert(id.clone().into_bytes());
        id
    };

    let mut out = String::new();
    let tail = format!("\tVN:{}\tCL:{}\n", clean(version), clean(cl));
    if ends.is_empty() {
        out.push_str(&format!("@PG\tID:{}\tPN:{name}{tail}", next_id()));
    }
    for e in ends {
        let pp = String::from_utf8_lossy(pgs[e].id);
        out.push_str(&format!("@PG\tID:{}\tPN:{name}\tPP:{pp}{tail}", next_id()));
    }
    out
}

/// A SAM header value may not hold a tab or a line break: control characters become spaces.
/// (The exact argv is kept in the `@CO mm` JSON.)
fn clean(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// (ID, PP) of each added line, for compact expectations.
    fn added(header: &str, name: &str) -> Vec<(String, Option<String>)> {
        pg_lines(header.as_bytes(), name, "1.0", "x y")
            .lines()
            .map(|l| {
                let f: Vec<&str> = l.split('\t').collect();
                assert_eq!(f[0], "@PG");
                assert!(
                    f[1].starts_with("ID:") && f[2] == format!("PN:{name}"),
                    "{l}"
                );
                let pp = f[3].strip_prefix("PP:").map(str::to_string);
                let k = if pp.is_some() { 4 } else { 3 };
                assert_eq!(&f[k..], ["VN:1.0", "CL:x y"], "{l}");
                (f[1][3..].to_string(), pp)
            })
            .collect()
    }

    fn v(xs: &[(&str, Option<&str>)]) -> Vec<(String, Option<String>)> {
        xs.iter()
            .map(|(a, b)| (a.to_string(), b.map(str::to_string)))
            .collect()
    }

    #[test]
    fn no_pg_gives_one_unlinked_line() {
        assert_eq!(
            added("@HD\tVN:1.6\n@SQ\tSN:c\tLN:9\n", "mmst"),
            v(&[("mmst", None)])
        );
        assert_eq!(added("", "mmst"), v(&[("mmst", None)]));
    }

    #[test]
    fn standalone_lines_link_to_the_last() {
        assert_eq!(
            added("@PG\tID:bwa\tPN:bwa\n", "mmst"),
            v(&[("mmst", Some("bwa"))])
        );
        assert_eq!(
            added("@PG\tID:a\n@PG\tID:b\n", "mmst"),
            v(&[("mmst", Some("b"))])
        );
    }

    #[test]
    fn one_line_per_chain_end() {
        let chain = "@PG\tID:a\n@PG\tID:b\tPP:a\n";
        assert_eq!(added(chain, "m"), v(&[("m", Some("b"))]));
        let two = "@PG\tID:a\n@PG\tID:b\tPP:a\n@PG\tID:c\n@PG\tID:d\tPP:c\n";
        assert_eq!(added(two, "m"), v(&[("m", Some("b")), ("m.1", Some("d"))]));
        let branch = "@PG\tID:a\n@PG\tID:b\tPP:a\n@PG\tID:c\tPP:a\n";
        assert_eq!(
            added(branch, "m"),
            v(&[("m", Some("b")), ("m.1", Some("c"))])
        );
    }

    #[test]
    fn standalone_lines_are_ignored_when_a_chain_exists() {
        assert_eq!(
            added("@PG\tID:a\n@PG\tID:b\tPP:a\n@PG\tID:c\n", "m"),
            v(&[("m", Some("b"))])
        );
        assert_eq!(
            added("@PG\tID:c\n@PG\tID:a\n@PG\tID:b\tPP:a\n", "m"),
            v(&[("m", Some("b"))])
        );
    }

    #[test]
    fn broken_links_count_as_no_link() {
        // PP to a missing program, and PP to itself, are ignored (htslib warns and ignores them).
        assert_eq!(added("@PG\tID:a\tPP:zz\n", "m"), v(&[("m", Some("a"))]));
        assert_eq!(added("@PG\tID:a\tPP:a\n", "m"), v(&[("m", Some("a"))]));
        // A cycle has no end and no unnamed line: no PP.
        assert_eq!(
            added("@PG\tID:a\tPP:b\n@PG\tID:b\tPP:a\n", "m"),
            v(&[("m", None)])
        );
    }

    #[test]
    fn forward_links_work() {
        assert_eq!(
            added("@PG\tID:b\tPP:a\n@PG\tID:a\n", "m"),
            v(&[("m", Some("b"))])
        );
    }

    #[test]
    fn ids_are_made_unique_with_one_counter() {
        assert_eq!(added("@PG\tID:m\n", "m"), v(&[("m.1", Some("m"))]));
        let h = "@PG\tID:m\n@PG\tID:m.1\tPP:m\n@PG\tID:c\n@PG\tID:d\tPP:c\n";
        assert_eq!(
            added(h, "m"),
            v(&[("m.2", Some("m.1")), ("m.3", Some("d"))])
        );
    }

    #[test]
    fn crlf_and_tag_order_in_input_do_not_matter() {
        assert_eq!(
            added("@PG\tPN:x\tID:a\r\n@PG\tPP:a\tID:b\r\n", "m"),
            v(&[("m", Some("b"))])
        );
    }

    /// Review finding CR-10: the ID was written from the raw name.
    #[test]
    fn cr10_tool_name_with_tab_is_cleaned_in_id_too() {
        assert_eq!(
            pg_lines(b"", "a\tb", "1", "x"),
            "@PG\tID:a b\tPN:a b\tVN:1\tCL:x\n"
        );
    }

    #[test]
    fn values_never_hold_tabs_or_newlines() {
        let s = pg_lines(b"", "m", "1\t0", "a\tb\nc");
        assert_eq!(s, "@PG\tID:m\tPN:m\tVN:1 0\tCL:a b c\n");
    }
}
