//! The record through the public API, with real files (under CARGO_TARGET_TMPDIR, never the repo).

use mmio::{Provenance, is_record_line};
use std::path::{Path, PathBuf};
use xxhash_rust::xxh3::xxh3_64;

fn tmp(name: &str) -> PathBuf {
    let d = Path::new(env!("CARGO_TARGET_TMPDIR")).join("mmio-record");
    std::fs::create_dir_all(&d).unwrap();
    d.join(name)
}

fn write(name: &str, data: &[u8]) -> PathBuf {
    let p = tmp(name);
    std::fs::write(&p, data).unwrap();
    p
}

/// The quick fingerprint of a file under 1 MiB, from its definition.
fn quick_small(data: &[u8]) -> String {
    let mut v = (data.len() as u64).to_le_bytes().to_vec();
    v.extend_from_slice(data);
    format!("xxh3:{:016x}", xxh3_64(&v))
}

fn json_path(p: &Path) -> String {
    p.to_str()
        .unwrap()
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
}

#[test]
fn exact_record() {
    let data = b"chr1\t0\t10\n";
    let p = write("exact.bed", data);
    let prov = Provenance::new("mmx", "0.1.0", Some("a1b2c3d4e5f6"))
        .args(["intersect", "-a", "x y.bed", "--name=\"q\""])
        .input(&p)
        .input("-")
        .schema(&[("chrom", "str"), ("start", "u64")]);
    let want = format!(
        concat!(
            r#"{{"tool":"mmx","version":"0.1.0","git":"a1b2c3d4e5f6","#,
            r#""cmd":["intersect","-a","x y.bed","--name=\"q\""],"#,
            r#""inputs":[{{"path":"{}","size":{},"fp":"{}"}},{{"path":"-"}}],"#,
            r#""schema":[["chrom","str"],["start","u64"]]}}"#
        ),
        json_path(&p),
        data.len(),
        quick_small(data)
    );
    assert_eq!(prov.json(), want);
    assert_eq!(prov.table_line(), format!("#mm {want}\n"));
    assert_eq!(prov.vcf_line(), format!("##mm={want}\n"));
    assert_eq!(prov.sam_co_line(), format!("@CO\tmm {want}\n"));
}

#[test]
fn optional_fields_are_left_out() {
    let a = Provenance::new("mmx", "1", None).json().to_string();
    assert_eq!(a, r#"{"tool":"mmx","version":"1","cmd":[],"inputs":[]}"#);
    let b = Provenance::new("mmx", "1", Some("")).json().to_string();
    assert_eq!(a, b, "an empty MMIO_GIT counts as none");
}

#[test]
fn relative_paths_get_abs() {
    let p = write("rel.txt", b"x");
    let cwd = std::env::current_dir().unwrap();
    let Ok(rel) = p.strip_prefix(&cwd) else {
        eprintln!("target dir is outside the package: skipped");
        return;
    };
    let j = Provenance::new("t", "1", None)
        .input(rel)
        .json()
        .to_string();
    assert!(
        j.contains(&format!(
            r#""path":"{}","abs":"{}","#,
            json_path(rel),
            json_path(&p)
        )),
        "{j}"
    );
    let dotted = Path::new(".").join(rel);
    let j = Provenance::new("t", "1", None)
        .input(&dotted)
        .json()
        .to_string();
    assert!(
        j.contains(&format!(r#""abs":"{}""#, json_path(&p))),
        "./ is normalised: {j}"
    );
}

#[test]
fn non_files_have_no_fingerprint() {
    let dir = tmp("adir");
    std::fs::create_dir_all(&dir).unwrap();
    let missing = tmp("missing.bed");
    let _ = std::fs::remove_file(&missing);
    let j = Provenance::new("t", "1", None)
        .input(&dir)
        .input(&missing)
        .json()
        .to_string();
    assert!(!j.contains("\"fp\"") && !j.contains("\"size\""), "{j}");
}

#[test]
fn full_fingerprint_is_xxh3_of_the_content() {
    let data: Vec<u8> = (0..3_000_000u32)
        .map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as u8)
        .collect();
    let p = write("big.bin", &data);
    let j = Provenance::new("t", "1", None)
        .full(true)
        .input(&p)
        .json()
        .to_string();
    assert!(
        j.contains(&format!(
            r#""size":3000000,"fp":"xxh3full:{:016x}""#,
            xxh3_64(&data)
        )),
        "{j}"
    );
    let q = Provenance::new("t", "1", None).input(&p).json().to_string();
    assert!(
        q.contains(r#""fp":"xxh3:"#) && !q.contains("xxh3full"),
        "{q}"
    );
}

#[test]
fn same_inputs_give_the_same_bytes() {
    let p = write("det.bed", b"a\t1\t2\n");
    let make = || {
        Provenance::new("t", "1", Some("abc"))
            .args(["-i", "det.bed"])
            .input(&p)
            .table_line()
    };
    assert_eq!(make(), make());
    // A changed file changes the record.
    let before = make();
    std::fs::write(&p, b"a\t1\t3\n").unwrap();
    assert_ne!(make(), before);
}

#[test]
fn lines_are_single_lines_and_recognised() {
    let p = Provenance::new("t", "1", None).args(["a\tb", "c\nd", "e\r\u{0}"]);
    for line in [p.table_line(), p.vcf_line(), p.sam_co_line()] {
        let body = line.strip_suffix('\n').unwrap();
        assert!(!body.contains('\n') && !body.contains('\r'), "{line:?}");
        assert!(is_record_line(&line), "{line:?}");
    }
    assert!(
        !p.json().contains('\t'),
        "no raw tab, so the @CO line has two fields"
    );
}

#[cfg(unix)]
#[test]
fn non_utf8_arguments_and_paths_are_flagged() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    let p = Provenance::new("t", "1", None)
        .args([OsStr::from_bytes(b"-i"), OsStr::from_bytes(b"x\xff.bed")])
        .input(OsStr::from_bytes(b"/no/such/\xfe"));
    let j = p.json();
    assert!(j.ends_with(r#","lossy":true}"#), "{j}");
    assert!(j.contains("x\u{fffd}.bed"), "{j}");
    let clean = Provenance::new("t", "1", None).args(["x"]);
    assert!(!clean.json().contains("lossy"));
}

/// A FIFO is never opened: opening one blocks until a writer appears.
#[cfg(unix)]
#[test]
fn fifo_inputs_are_not_opened() {
    let f = tmp("a.fifo");
    let _ = std::fs::remove_file(&f);
    let ok = std::process::Command::new("mkfifo")
        .arg(&f)
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if !ok {
        eprintln!("mkfifo unavailable: skipped");
        return;
    }
    let (tx, rx) = std::sync::mpsc::channel();
    let f2 = f.clone();
    std::thread::spawn(move || {
        let j = Provenance::new("t", "1", None)
            .input(&f2)
            .json()
            .to_string();
        let _ = tx.send(j);
    });
    let j = rx
        .recv_timeout(std::time::Duration::from_secs(10))
        .expect("json() blocked on a FIFO");
    assert!(!j.contains("\"fp\""), "{j}");
    let _ = std::fs::remove_file(&f);
}

#[test]
fn sam_pg_lines_use_the_tool_and_arguments() {
    let p = Provenance::new("mmst", "0.3.0", None).args(["view", "-b", "in.bam"]);
    assert_eq!(
        p.sam_pg_lines("@HD\tVN:1.6\n@PG\tID:bwa\tPN:bwa\tVN:0.7\n"),
        "@PG\tID:mmst\tPN:mmst\tPP:bwa\tVN:0.3.0\tCL:mmst view -b in.bam\n"
    );
}

/// Review finding CR-3: the fingerprint is taken when the input is added, before the tool
/// creates an output that may overwrite it.
#[test]
fn cr03_fingerprint_is_taken_when_the_input_is_added() {
    if !mmio::enabled() {
        return; // MM_NO_PROVENANCE is set in this environment: fingerprints are deferred
    }
    let p = write("cr03.bed", b"0123456789");
    let prov = Provenance::new("t", "1", None).input(&p);
    std::fs::write(&p, b"").unwrap();
    let j = prov.json();
    assert!(
        j.contains(&format!(
            r#""size":10,"fp":"{}""#,
            quick_small(b"0123456789")
        )),
        "{j}"
    );
}

/// Inputs added while provenance is off are fingerprinted when the JSON is built, and `full`
/// after `input` fingerprints again.
#[test]
fn deferred_and_refreshed_fingerprints() {
    let p = write("deferred.bed", b"abc");
    let j = Provenance::new("t", "1", None)
        .off(true)
        .input(&p)
        .off(false)
        .json()
        .to_string();
    assert!(
        j.contains(&format!(r#""size":3,"fp":"{}""#, quick_small(b"abc"))),
        "{j}"
    );
    let j = Provenance::new("t", "1", None)
        .input(&p)
        .input("-")
        .full(true)
        .json()
        .to_string();
    let full = format!(r#""size":3,"fp":"xxh3full:{:016x}""#, xxh3_64(b"abc"));
    assert!(j.contains(&full) && j.contains(r#"{"path":"-"}"#), "{j}");
}

/// Review finding CR-6: `--no-provenance` must be visible to tools that write `@PG` into pipes.
#[test]
fn cr06_off_turns_off_is_on_and_wanted() {
    let p = Provenance::new("t", "1", None).off(true);
    assert!(!p.is_on());
    assert!(!p.wanted(Some(Path::new("out.tsv"))));
    let q = Provenance::new("t", "1", None);
    assert_eq!(q.is_on(), mmio::enabled());
}
