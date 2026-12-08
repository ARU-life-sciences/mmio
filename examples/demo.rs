//! A minimal mm*-style tool, used by the tests and by `dev/*.sh` to see mmio's output as a tool
//! writes it.
//!
//! demo [-o FILE] [--no-provenance] [--provenance-full] [--format table|vcf|sam|json]
//!      [--tool NAME] [--header SAMHEADER] [--schema] INPUT...
//!
//! table (default): the record, then "path<TAB>bytes" per input.
//! vcf:  a VCF header with the record.     sam: SAMHEADER, then the @PG line(s) and @CO line.
//! json: just the JSON (always, whatever the destination).
//! --tool NAME stands in for the tool name (to compare @PG chaining with samtools).

use std::ffi::OsString;
use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::path::PathBuf;

fn main() {
    if let Err(e) = run() {
        if e.kind() == io::ErrorKind::BrokenPipe {
            return;
        }
        eprintln!("demo: {e}");
        std::process::exit(1);
    }
}

fn run() -> io::Result<()> {
    let mut args = std::env::args_os().skip(1);
    let (mut output, mut off, mut full, mut schema) = (None::<PathBuf>, false, false, false);
    let (mut format, mut tool, mut header) = ("table".to_string(), None::<String>, None::<PathBuf>);
    let mut inputs: Vec<OsString> = Vec::new();
    while let Some(a) = args.next() {
        let mut val = || {
            args.next()
                .ok_or_else(|| io::Error::other(format!("{a:?} needs a value")))
        };
        match a.to_str() {
            Some("-o") => output = Some(val()?.into()),
            Some("--no-provenance") => off = true,
            Some("--provenance-full") => full = true,
            Some("--schema") => schema = true,
            Some("--format") => format = val()?.to_string_lossy().into_owned(),
            Some("--tool") => tool = Some(val()?.to_string_lossy().into_owned()),
            Some("--header") => header = Some(val()?.into()),
            _ => inputs.push(a),
        }
    }

    let base = match &tool {
        Some(t) => mmio::Provenance::new(t, "1.0", None),
        None => mmio::provenance!(),
    };
    let mut prov = base
        .args(std::env::args_os().skip(1))
        .off(off)
        .full(full)
        .inputs(&inputs);
    if schema {
        prov = prov.schema(&[("path", "str"), ("bytes", "u64")]);
    }

    let sink: Box<dyn Write> = match output.as_deref() {
        Some(p) if p.as_os_str() != "-" => Box::new(File::create(p)?),
        _ => Box::new(io::stdout().lock()),
    };
    let mut out = BufWriter::new(sink);
    let wanted = prov.wanted(output.as_deref());
    match format.as_str() {
        "json" => writeln!(out, "{}", prov.json())?,
        "vcf" => {
            out.write_all(b"##fileformat=VCFv4.2\n")?;
            if wanted {
                out.write_all(prov.vcf_line().as_bytes())?;
            }
            out.write_all(b"#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n")?;
        }
        "sam" => {
            let h = match &header {
                Some(p) => std::fs::read(p)?,
                None => Vec::new(),
            };
            out.write_all(&h)?;
            if wanted {
                out.write_all(prov.sam_pg_lines(&h).as_bytes())?;
                out.write_all(prov.sam_co_line().as_bytes())?;
            }
        }
        _ => {
            if wanted {
                prov.write_table(&mut out)?;
            }
            for i in &inputs {
                let n = std::fs::metadata(i).map(|m| m.len()).unwrap_or(0);
                writeln!(out, "{}\t{n}", i.to_string_lossy())?;
            }
        }
    }
    out.flush()
}
