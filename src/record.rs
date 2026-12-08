//! The provenance record.

use crate::{fingerprint, json, sam};
use std::ffi::{OsStr, OsString};
use std::fmt::Write as _;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// One output's provenance record: the tool, its version and git commit, the command line, and an
/// identity for each input. Make it with [`provenance!`](crate::provenance), which captures the
/// calling tool's name and version.
///
/// Each input's fingerprint is taken when the input is added, so build the record before creating
/// any output: an output may overwrite an input (`-o x.bed x.bed`, as in `sort -o f f`). The JSON
/// is built once, on first use.
#[derive(Debug)]
pub struct Provenance {
    tool: String,
    version: String,
    git: Option<String>,
    cmd: Vec<OsString>,
    inputs: Vec<Input>,
    schema: Vec<(String, String)>,
    full: bool,
    off: bool,
    json: OnceLock<String>,
}

#[derive(Debug)]
struct Input {
    path: PathBuf,
    /// The absolute path, when it differs from `path`.
    abs: Option<PathBuf>,
    /// `None`: not taken yet (provenance was off when the input was added; taken when the JSON is
    /// built). `Some(None)`: nothing to fingerprint (stdin, a FIFO, a directory, a missing file).
    fp: Option<Option<(u64, String)>>,
}

impl Provenance {
    /// A record for `tool` at `version`. Use [`provenance!`](crate::provenance) instead, which
    /// fills these in from the calling crate at compile time.
    pub fn new(tool: &str, version: &str, git: Option<&str>) -> Self {
        Provenance {
            tool: tool.to_string(),
            version: version.to_string(),
            git: git.filter(|g| !g.is_empty()).map(str::to_string),
            cmd: Vec::new(),
            inputs: Vec::new(),
            schema: Vec::new(),
            full: false,
            off: false,
            json: OnceLock::new(),
        }
    }

    /// The command line after the program name, usually `std::env::args_os().skip(1)`.
    pub fn args<I, S>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<OsString>,
    {
        self.cmd = args.into_iter().map(Into::into).collect();
        self.json = OnceLock::new();
        self
    }

    /// Add an input, as the user gave it, and take its fingerprint now (if provenance is on).
    /// `-` means stdin, recorded without a fingerprint, as are FIFOs, directories and files that
    /// can't be read: the tool reports those errors itself.
    pub fn input(mut self, path: impl AsRef<Path>) -> Self {
        let path = path.as_ref().to_path_buf();
        let stdin = path.as_os_str() == OsStr::new("-");
        let abs = if stdin {
            None
        } else {
            std::path::absolute(&path).ok().filter(|a| *a != path)
        };
        let fp = if stdin {
            Some(None)
        } else {
            self.take_fp(&path)
        };
        self.inputs.push(Input { path, abs, fp });
        self.json = OnceLock::new();
        self
    }

    fn take_fp(&self, path: &Path) -> Option<Option<(u64, String)>> {
        self.is_on().then(|| fingerprint::of_path(path, self.full))
    }

    /// Add several inputs, in order.
    pub fn inputs<I, P>(mut self, paths: I) -> Self
    where
        I: IntoIterator<Item = P>,
        P: AsRef<Path>,
    {
        for p in paths {
            self = self.input(p);
        }
        self
    }

    /// Column names and types for tabular output, so a database can load the TSV without guessing.
    /// Types: `str`, `i64`, `u64`, `f64`, `bool`.
    pub fn schema(mut self, columns: &[(&str, &str)]) -> Self {
        self.schema = columns
            .iter()
            .map(|(n, t)| (n.to_string(), t.to_string()))
            .collect();
        self.json = OnceLock::new();
        self
    }

    /// Fingerprint whole files (`--provenance-full`) instead of the size and first and last MiB.
    /// Call it before adding inputs (inputs already added are fingerprinted again).
    pub fn full(mut self, yes: bool) -> Self {
        if yes != self.full {
            self.full = yes;
            let fps: Vec<_> = self
                .inputs
                .iter()
                .map(|i| match i.fp {
                    Some(None) if i.path.as_os_str() == OsStr::new("-") => Some(None),
                    _ => self.take_fp(&i.path),
                })
                .collect();
            for (i, fp) in self.inputs.iter_mut().zip(fps) {
                i.fp = fp;
            }
        }
        self.json = OnceLock::new();
        self
    }

    /// Turn the record off for this run (`--no-provenance`).
    pub fn off(mut self, yes: bool) -> Self {
        self.off = yes;
        self
    }

    /// Whether provenance is on for this run: no `--no-provenance` ([`off`](Self::off)) and no
    /// `MM_NO_PROVENANCE`. A tool that writes the record somewhere [`wanted`](Self::wanted) doesn't
    /// cover (SAM `@PG` into a pipe, as samtools does; the record on stderr) checks this instead.
    pub fn is_on(&self) -> bool {
        !self.off && crate::enabled()
    }

    /// Whether to write the record to `output`: the tool's `-o` value, with `None` or `-` meaning
    /// stdout. True only when provenance [`is_on`](Self::is_on) and the output is a file: a named
    /// path that isn't a device or FIFO, or stdout redirected to an empty regular file (see
    /// [`is_file_output`](crate::is_file_output)). A pipe or a terminal never gets the record.
    /// Call it before writing anything.
    pub fn wanted(&self, output: Option<&Path>) -> bool {
        self.is_on() && crate::is_file_output(output)
    }

    /// The record as one line of JSON, without a newline. Keys, in order: `tool`, `version`,
    /// `git` (if known), `cmd`, `inputs`, `schema` (if set), `lossy` (only if true: some path or
    /// argument was not UTF-8 and was written with U+FFFD).
    pub fn json(&self) -> &str {
        self.json.get_or_init(|| self.build_json())
    }

    fn build_json(&self) -> String {
        let mut o = String::with_capacity(256);
        let mut lossy = false;
        o.push_str("{\"tool\":");
        json::push_str(&mut o, &self.tool);
        o.push_str(",\"version\":");
        json::push_str(&mut o, &self.version);
        if let Some(g) = &self.git {
            o.push_str(",\"git\":");
            json::push_str(&mut o, g);
        }
        o.push_str(",\"cmd\":[");
        for (i, a) in self.cmd.iter().enumerate() {
            if i > 0 {
                o.push(',');
            }
            json::push_os(&mut o, a, &mut lossy);
        }
        o.push_str("],\"inputs\":[");
        for (i, p) in self.inputs.iter().enumerate() {
            if i > 0 {
                o.push(',');
            }
            self.push_input(&mut o, p, &mut lossy);
        }
        o.push(']');
        if !self.schema.is_empty() {
            o.push_str(",\"schema\":[");
            for (i, (n, t)) in self.schema.iter().enumerate() {
                if i > 0 {
                    o.push(',');
                }
                o.push('[');
                json::push_str(&mut o, n);
                o.push(',');
                json::push_str(&mut o, t);
                o.push(']');
            }
            o.push(']');
        }
        if lossy {
            o.push_str(",\"lossy\":true");
        }
        o.push('}');
        o
    }

    fn push_input(&self, o: &mut String, i: &Input, lossy: &mut bool) {
        o.push_str("{\"path\":");
        json::push_os(o, i.path.as_os_str(), lossy);
        if let Some(abs) = &i.abs {
            o.push_str(",\"abs\":");
            json::push_os(o, abs.as_os_str(), lossy);
        }
        let fp = match &i.fp {
            Some(fp) => fp.clone(),
            None => fingerprint::of_path(&i.path, self.full),
        };
        if let Some((size, fp)) = fp {
            let _ = write!(o, ",\"size\":{size},\"fp\":\"{fp}\"");
        }
        o.push('}');
    }

    /// `#mm {json}\n`: the first line of a table (TSV, BED, bedGraph, tblout), or the line after
    /// `##gff-version 3` in GFF3.
    pub fn table_line(&self) -> String {
        format!("#mm {}\n", self.json())
    }

    /// Write [`table_line`](Self::table_line) to `w`.
    pub fn write_table<W: Write + ?Sized>(&self, w: &mut W) -> io::Result<()> {
        w.write_all(self.table_line().as_bytes())
    }

    /// `##mm={json}\n`, a VCF meta line (unstructured, so htslib keeps it).
    pub fn vcf_line(&self) -> String {
        format!("##mm={}\n", self.json())
    }

    /// The `@PG` line(s) to add to a SAM header, chained to the existing `@PG` lines in `header`
    /// as samtools would chain them (one per chain end; usually one). htslib puts new `@PG` lines
    /// after the last existing `@PG`. `CL` is the tool name and arguments joined by spaces.
    pub fn sam_pg_lines(&self, header: impl AsRef<[u8]>) -> String {
        let mut cl = self.tool.clone();
        for a in &self.cmd {
            cl.push(' ');
            cl.push_str(&a.to_string_lossy());
        }
        sam::pg_lines(header.as_ref(), &self.tool, &self.version, &cl)
    }

    /// `@CO\tmm {json}\n`, the full record as a SAM header comment (it goes at the end of the header).
    pub fn sam_co_line(&self) -> String {
        format!("@CO\tmm {}\n", self.json())
    }
}
