//! The files-only rule, the opt-outs and JSON validity, through the `demo` example run as a tool.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// target/<profile>/examples/demo (cargo test builds the examples). The test binary sits in
/// target/<profile>/deps, or deeper under build/ with cargo's newer build-dir layout, so look in
/// each ancestor.
fn demo() -> Command {
    let exe = std::env::current_exe().unwrap();
    let name = format!("demo{}", std::env::consts::EXE_SUFFIX);
    let bin = exe
        .ancestors()
        .map(|d| d.join("examples").join(&name))
        .find(|p| p.is_file())
        .unwrap_or_else(|| panic!("examples/demo not found above {}", exe.display()));
    assert_fresh(&bin);
    let mut c = Command::new(bin);
    c.env_remove(mmio::ENV_OFF);
    c
}

/// `cargo test --test cli` does not rebuild examples, so these tests could run an old demo
/// without noticing. Refuse a demo older than any `.rs` source it is built from (only `.rs`:
/// editor swap and backup files change without needing a rebuild, review finding CR-7).
fn assert_fresh(bin: &Path) {
    let built = std::fs::metadata(bin).and_then(|m| m.modified()).unwrap();
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut stack = vec![root.join("src"), root.join("examples")];
    while let Some(p) = stack.pop() {
        if p.is_dir() {
            stack.extend(std::fs::read_dir(&p).unwrap().map(|e| e.unwrap().path()));
        } else if p.extension().is_some_and(|e| e == "rs")
            && std::fs::metadata(&p)
                .and_then(|m| m.modified())
                .is_ok_and(|t| t > built)
        {
            panic!(
                "{} is newer than {}: run `cargo test` (all targets) or `cargo build --example demo`",
                p.display(),
                bin.display()
            );
        }
    }
}

fn tmp(name: &str) -> PathBuf {
    let d = Path::new(env!("CARGO_TARGET_TMPDIR")).join("mmio-cli");
    std::fs::create_dir_all(&d).unwrap();
    d.join(name)
}

/// An input file of 10 bytes, one per test: tests run in parallel, and rewriting a shared one
/// while another test's demo reads it made them flaky (review finding CR-5).
fn input(test: &str) -> PathBuf {
    let p = tmp(&format!("{test}.in.bed"));
    std::fs::write(&p, b"chr1\t0\t10\n").unwrap();
    p
}

/// Run with stdout redirected to a regular file (`> out`), return what it wrote.
fn to_file(c: &mut Command, name: &str) -> String {
    let out = tmp(name);
    let f = std::fs::File::create(&out).unwrap();
    let st = c.stdout(Stdio::from(f)).status().unwrap();
    assert!(st.success());
    std::fs::read_to_string(&out).unwrap()
}

/// Run with stdout to a pipe (`| cat`).
fn to_pipe(c: &mut Command) -> String {
    let o = c.output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    String::from_utf8(o.stdout).unwrap()
}

#[test]
fn stdout_to_a_file_gets_the_record() {
    let i = input("stdout_to_a_file_gets_the_record");
    let s = to_file(demo().arg(&i), "file.tsv");
    let first = s.lines().next().unwrap();
    assert!(
        first.starts_with("#mm {\"tool\":\"mm-io\",\"version\":"),
        "{s}"
    );
    assert_eq!(s.lines().count(), 2);
}

#[test]
fn stdout_to_a_pipe_does_not() {
    let i = input("stdout_to_a_pipe_does_not");
    let s = to_pipe(demo().arg(&i));
    assert_eq!(s, format!("{}\t10\n", i.display()));
}

#[test]
fn dash_o_file_gets_it_and_dash_o_dash_follows_stdout() {
    let i = input("dash_o_file_gets_it_and_dash_o_dash_follows_stdout");
    let out = tmp("dash_o.tsv");
    to_pipe(demo().arg("-o").arg(&out).arg(&i));
    assert!(std::fs::read_to_string(&out).unwrap().starts_with("#mm {"));
    assert!(!to_pipe(demo().args(["-o", "-"]).arg(&i)).contains("#mm"));
    assert!(to_file(demo().args(["-o", "-"]).arg(&i), "dash.tsv").starts_with("#mm {"));
    // /dev/null is not a file: nothing written (and nothing to read back, but it must not fail).
    to_pipe(demo().args(["-o", "/dev/null"]).arg(&i));
}

#[test]
fn opt_outs() {
    let i = input("opt_outs");
    let has = |c: &mut Command, n: &str| to_file(c.arg(&i), n).starts_with("#mm ");
    assert!(!has(demo().arg("--no-provenance"), "flag.tsv"));
    assert!(!has(demo().env(mmio::ENV_OFF, "1"), "env1.tsv"));
    assert!(!has(demo().env(mmio::ENV_OFF, "yes"), "envyes.tsv"));
    assert!(has(demo().env(mmio::ENV_OFF, "0"), "env0.tsv"));
    assert!(has(demo().env(mmio::ENV_OFF, ""), "envempty.tsv"));
}

#[test]
fn reruns_are_byte_identical() {
    let i = input("reruns_are_byte_identical");
    let a = to_file(demo().arg("--schema").arg(&i), "det_a.tsv");
    let b = to_file(demo().arg("--schema").arg(&i), "det_b.tsv");
    assert_eq!(a, b);
    assert!(
        a.contains("\"schema\":[[\"path\",\"str\"],[\"bytes\",\"u64\"]]"),
        "{a}"
    );
}

#[test]
fn vcf_and_sam_forms() {
    let i = input("vcf_and_sam_forms");
    let v = to_file(demo().args(["--format", "vcf"]).arg(&i), "x.vcf");
    let l: Vec<&str> = v.lines().collect();
    assert_eq!(l[0], "##fileformat=VCFv4.2");
    assert!(l[1].starts_with("##mm={\"tool\":"), "{v}");
    let h = tmp("h.sam");
    std::fs::write(&h, "@HD\tVN:1.6\n@PG\tID:bwa\tPN:bwa\n").unwrap();
    let s = to_file(
        demo().args(["--format", "sam", "--header"]).arg(&h),
        "x.sam",
    );
    let l: Vec<&str> = s.lines().collect();
    assert!(
        l[2].starts_with("@PG\tID:mm-io\tPN:mm-io\tPP:bwa\tVN:"),
        "{s}"
    );
    assert!(l[2].contains("\tCL:mm-io --format sam --header "), "{s}");
    assert!(l[3].starts_with("@CO\tmm {\"tool\":\"mm-io\""), "{s}");
}

/// Python's json module as an independent parser: random arguments, including every control
/// character, quotes, backslashes and multi-byte characters, must come back exactly.
#[test]
fn json_round_trips_through_python() {
    if Command::new("python3")
        .arg("-c")
        .arg("1")
        .status()
        .map(|s| !s.success())
        .unwrap_or(true)
    {
        eprintln!("python3 unavailable: skipped");
        return;
    }
    let pool: Vec<char> = (0u32..0x20)
        .chain([
            0x7f,
            '"' as u32,
            '\\' as u32,
            '/' as u32,
            ' ' as u32,
            0xe9,
            0x85,
            0x2028,
            0x2029,
            0x65e5,
            0x1f9ec,
        ])
        .chain('a' as u32..='e' as u32)
        .filter_map(char::from_u32)
        .collect();
    let mut x: u64 = 0x9e3779b97f4a7c15;
    let mut rnd = || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x
    };
    for case in 0..20 {
        let args: Vec<String> = (0..1 + rnd() % 6)
            .map(|_| {
                (0..rnd() % 12)
                    .map(|_| pool[(rnd() % pool.len() as u64) as usize])
                    .filter(|&c| c != '\0')
                    .collect()
            })
            .collect();
        // NUL can't be in an argv string; every other char can.
        let mut c = demo();
        c.args(["--format", "json"]).args(&args);
        let json = to_pipe(&mut c);
        let py = Command::new("python3")
            .args(["-c", "import json,sys; r=json.loads(sys.stdin.read()); print('\\n'.join(a.encode().hex() for a in r['cmd']))"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .and_then(|mut ch| {
                use std::io::Write;
                ch.stdin.take().unwrap().write_all(json.as_bytes())?;
                ch.wait_with_output()
            })
            .unwrap();
        assert!(py.status.success(), "case {case}: python rejected {json:?}");
        let got: Vec<String> = String::from_utf8(py.stdout)
            .unwrap()
            .lines()
            .map(str::to_string)
            .collect();
        let mut want: Vec<String> = vec!["--format".into(), "json".into()];
        want.extend(args.iter().cloned());
        let want_hex: Vec<String> = want
            .iter()
            .map(|a| a.bytes().map(|b| format!("{b:02x}")).collect())
            .collect();
        assert_eq!(got, want_hex, "case {case}: {json:?}");
    }
}

#[test]
fn broken_pipe_is_quiet() {
    let i = input("broken_pipe_is_quiet");
    let many: Vec<&Path> = std::iter::repeat_n(i.as_path(), 2000).collect();
    let mut child = demo()
        .args(&many)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    drop(child.stdout.take()); // like `| head -0`
    let o = child.wait_with_output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
}

/// Review finding CR-1: the record goes only at the start of an empty file, never mid-file
/// (`>>` onto a non-empty file, or a group of commands that has already written).
#[test]
fn cr01_record_only_at_the_start_of_an_empty_file() {
    use std::io::Write;
    let i = input("cr01");
    let out = tmp("cr01.tsv");
    let run = |f: std::fs::File| assert!(demo().arg(&i).stdout(f).status().unwrap().success());
    // demo > out; demo >> out
    run(std::fs::File::create(&out).unwrap());
    run(std::fs::OpenOptions::new().append(true).open(&out).unwrap());
    let s = std::fs::read_to_string(&out).unwrap();
    assert!(s.starts_with("#mm {"), "{s}");
    assert_eq!(s.matches("#mm ").count(), 1, "{s}");
    assert_eq!(s.lines().count(), 3, "{s}");
    // { printf '#hdr\n'; demo; } > g
    let g = tmp("cr01_group.tsv");
    let mut f = std::fs::File::create(&g).unwrap();
    f.write_all(b"#hdr\n").unwrap();
    run(f);
    let s = std::fs::read_to_string(&g).unwrap();
    assert_eq!(s, format!("#hdr\n{}\t10\n", i.display()));
}

/// Review finding CR-3: `-o` naming the input (in place, as `sort -o f f`) truncates it before
/// the record is written; the record must describe the input as it was when read.
#[test]
fn cr03_in_place_output_fingerprints_the_original_input() {
    let x = input("cr03");
    to_pipe(demo().arg("-o").arg(&x).arg(&x));
    let s = std::fs::read_to_string(&x).unwrap();
    assert!(s.starts_with("#mm {") && s.contains("\"size\":10,"), "{s}");
}
