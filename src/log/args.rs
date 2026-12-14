//! The shared flags (feature `clap`).

use super::Level;
use std::path::{Path, PathBuf};

/// The run log's flags, the same in every mm* tool: `-v`/`--verbose` (twice for debug),
/// `-q`/`--quiet` and `--log FILE`. Flatten them into the tool's arguments; they are global, so
/// they work before or after a subcommand.
///
/// ```
/// use clap::Parser;
/// use mmio::log::LogArgs;
///
/// #[derive(Parser)]
/// struct Cli {
///     #[command(flatten)]
///     log: LogArgs,
/// }
///
/// let cli = Cli::parse_from(["mmx", "-vv", "--log", "run.log"]);
/// assert_eq!(cli.log.level(), mmio::log::Level::Debug);
/// assert_eq!(cli.log.file.as_deref(), Some(std::path::Path::new("run.log")));
/// // then: mmio::log::init(mmio::log::config!().level(cli.log.level()).log_file(cli.log.file()))
/// ```
///
/// Requires clap 4.5 or later with its `derive` feature (mmio turns that on).
#[derive(clap::Args, Clone, Debug, Default, PartialEq, Eq)]
pub struct LogArgs {
    /// More on stderr: -v adds details (settings, per-file numbers, decisions), -vv debug output
    #[arg(short = 'v', long = "verbose", action = clap::ArgAction::Count, global = true)]
    pub verbose: u8,

    /// Only warnings and errors on stderr
    #[arg(short = 'q', long = "quiet", global = true, conflicts_with = "verbose")]
    pub quiet: bool,

    /// Also write a run log to FILE: everything at debug level, with clock times
    #[arg(id = "log", long = "log", value_name = "FILE", global = true)]
    pub file: Option<PathBuf>,
}

impl LogArgs {
    /// The level for stderr: from `-q`/`-v`, else `MM_LOG`, else normal (see
    /// [`Level::from_flags`]).
    pub fn level(&self) -> Level {
        Level::from_flags(self.verbose, self.quiet)
    }

    /// The `--log` file, for [`Config::log_file`](super::Config::log_file).
    pub fn file(&self) -> Option<&Path> {
        self.file.as_deref()
    }
}

/// [`LogArgs`] without the short forms: `--verbose` (twice for debug), `--quiet` and
/// `--log FILE`, global as well. For a tool whose subcommands already use `-v` or `-q` for
/// something else (`grep -v` and bedtools' `-v` invert, `trim -q` is a quality cutoff,
/// samtools' `-q` a MAPQ filter), which clap won't let a global `-v`/`-q` share.
///
/// ```
/// use clap::{Parser, Subcommand};
/// use mmio::log::LongLogArgs;
///
/// #[derive(Parser)]
/// struct Cli {
///     #[command(flatten)]
///     log: LongLogArgs,
///     #[command(subcommand)]
///     cmd: Cmd,
/// }
/// #[derive(Subcommand)]
/// enum Cmd {
///     Grep {
///         /// Keep the records that don't match
///         #[arg(short = 'v')]
///         invert: bool,
///     },
/// }
///
/// let cli = Cli::parse_from(["mmx", "grep", "-v", "--verbose"]);
/// assert!(matches!(cli.cmd, Cmd::Grep { invert: true }));
/// assert_eq!(cli.log.level(), mmio::log::Level::Verbose);
/// ```
#[derive(clap::Args, Clone, Debug, Default, PartialEq, Eq)]
pub struct LongLogArgs {
    /// More on stderr: --verbose adds details (settings, per-file numbers, decisions), twice
    /// debug output
    #[arg(long = "verbose", action = clap::ArgAction::Count, global = true)]
    pub verbose: u8,

    /// Only warnings and errors on stderr
    #[arg(long = "quiet", global = true, conflicts_with = "verbose")]
    pub quiet: bool,

    /// Also write a run log to FILE: everything at debug level, with clock times
    #[arg(id = "log", long = "log", value_name = "FILE", global = true)]
    pub file: Option<PathBuf>,
}

impl LongLogArgs {
    /// The level for stderr: from `--quiet`/`--verbose`, else `MM_LOG`, else normal (see
    /// [`Level::from_flags`]).
    pub fn level(&self) -> Level {
        Level::from_flags(self.verbose, self.quiet)
    }

    /// The `--log` file, for [`Config::log_file`](super::Config::log_file).
    pub fn file(&self) -> Option<&Path> {
        self.file.as_deref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::{CommandFactory, Parser, Subcommand};

    #[derive(Parser, Debug)]
    #[command(name = "mmx")]
    struct Cli {
        #[command(flatten)]
        log: LogArgs,
        #[command(subcommand)]
        cmd: Option<Cmd>,
    }

    #[derive(Subcommand, Debug)]
    enum Cmd {
        Count {
            /// A positional named `file`, as tools have: no clash with --log's id
            file: Option<PathBuf>,
        },
    }

    fn parse(args: &[&str]) -> Result<Cli, clap::Error> {
        Cli::try_parse_from(std::iter::once("mmx").chain(args.iter().copied()))
    }

    #[test]
    fn flags_parse_before_and_after_the_subcommand() {
        Cli::command().debug_assert();
        let c = parse(&[]).unwrap();
        assert_eq!(c.log, LogArgs::default());
        assert_eq!(parse(&["-v"]).unwrap().log.verbose, 1);
        assert_eq!(parse(&["-vv"]).unwrap().log.verbose, 2);
        assert_eq!(parse(&["-v", "--verbose"]).unwrap().log.verbose, 2);
        assert!(parse(&["--quiet"]).unwrap().log.quiet);
        let c = parse(&["count", "x.fa", "-q", "--log", "r.log"]).unwrap();
        assert!(c.log.quiet);
        assert_eq!(c.log.file(), Some(Path::new("r.log")));
        assert!(matches!(c.cmd, Some(Cmd::Count { file: Some(f) }) if f == Path::new("x.fa")));
        assert_eq!(parse(&["count", "-vv"]).unwrap().log.verbose, 2);
    }

    #[test]
    fn quiet_and_verbose_conflict() {
        let e = parse(&["-q", "-v"]).unwrap_err();
        assert_eq!(e.kind(), clap::error::ErrorKind::ArgumentConflict);
        assert!(parse(&["--log"]).is_err());
    }

    /// mmft, mmbt and mmst (2026-12-14): subcommands with their own `-v`/`-q` can't take the
    /// global short flags, but can take the long-only ones.
    #[test]
    fn long_only_flags_leave_v_and_q_to_subcommands() {
        #[derive(Parser, Debug)]
        #[command(name = "mmx")]
        struct Cli {
            #[command(flatten)]
            log: LongLogArgs,
            #[command(subcommand)]
            cmd: Sub,
        }
        #[derive(Subcommand, Debug, PartialEq)]
        enum Sub {
            Grep {
                #[arg(short = 'v')]
                invert: bool,
                file: Option<PathBuf>,
            },
            Trim {
                #[arg(short = 'q')]
                quality: Option<u8>,
            },
        }
        Cli::command().debug_assert();
        let p =
            |args: &[&str]| Cli::try_parse_from(std::iter::once("mmx").chain(args.iter().copied()));
        let c = p(&["grep", "-v", "--verbose", "--verbose", "x.fa"]).unwrap();
        assert_eq!(
            c.cmd,
            Sub::Grep {
                invert: true,
                file: Some("x.fa".into())
            }
        );
        assert_eq!(c.log.level(), Level::Debug);
        let c = p(&["--quiet", "trim", "-q", "20", "--log", "r.log"]).unwrap();
        assert_eq!(c.cmd, Sub::Trim { quality: Some(20) });
        assert_eq!(c.log.level(), Level::Quiet);
        assert_eq!(c.log.file(), Some(Path::new("r.log")));
        // no short forms, and the same conflict as LogArgs
        assert!(p(&["-q", "trim"]).is_err());
        assert_eq!(
            p(&["--quiet", "--verbose", "trim"]).unwrap_err().kind(),
            clap::error::ErrorKind::ArgumentConflict
        );
    }

    #[test]
    fn flags_win_over_the_environment() {
        // the env-free part: flags decide alone (MM_LOG is tested in log::tests)
        let l = |v, q| {
            LogArgs {
                verbose: v,
                quiet: q,
                file: None,
            }
            .level()
        };
        assert_eq!(l(0, true), Level::Quiet);
        assert_eq!(l(1, false), Level::Verbose);
        assert_eq!(l(2, false), Level::Debug);
    }
}
