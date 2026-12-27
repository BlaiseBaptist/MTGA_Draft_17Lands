//! Command line. Without options the app watches the Arena log.

use std::path::PathBuf;

use crate::draft::PACK_SIZE;

pub const USAGE: &str = "\
Usage: mtga-draft-tool [options]

Options:
  -f, --file <Player.log>  Arena log to read (default: found automatically)
  -d, --data <MTGA_Data>   Arena's data folder (default: read from the log)
  --data-dir <DIR>         Settings and datasets folder (default: mtga-draft-tool
                           beside the Python app's folder; also MTGA_DRAFT_TOOL_DIR)
  --offline                Start without any network access; downloads you ask
                           for in the window still work
  --overlay                Start in Mini Mode, with its own Wayland app ID
  --demo <dataset.json>    Practice draft over this dataset file (random packs)
  --pool <N>               Cards already picked when the demo starts (default 6)
  --seed <N>               Seed for the demo's random packs (default: the clock)
  --version                Print the version and exit
  -h, --help               Show this help";

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Args {
    pub file: Option<PathBuf>,
    pub data: Option<PathBuf>,
    pub data_dir: Option<PathBuf>,
    pub offline: bool,
    pub overlay: bool,
    pub demo: Option<PathBuf>,
    pub pool: Option<usize>,
    pub seed: Option<u64>,
    pub version: bool,
    pub help: bool,
}

pub const DEFAULT_POOL: usize = 6;

impl Args {
    /// Parse the arguments after the program name.
    pub fn parse<I: IntoIterator<Item = String>>(args: I) -> Result<Self, String> {
        let mut parsed = Self::default();
        let mut args = args.into_iter();
        while let Some(arg) = args.next() {
            let mut value = || args.next().ok_or_else(|| format!("{arg} needs a value"));
            match arg.as_str() {
                "-f" | "--file" => parsed.file = Some(value()?.into()),
                "-d" | "--data" => parsed.data = Some(value()?.into()),
                "--data-dir" => parsed.data_dir = Some(value()?.into()),
                "--offline" => parsed.offline = true,
                "--overlay" => parsed.overlay = true,
                "--demo" => parsed.demo = Some(value()?.into()),
                "--pool" => {
                    let n: usize = value()?.parse().map_err(|_| "--pool needs a number")?;
                    parsed.pool = Some(n.min(PACK_SIZE * 3));
                }
                "--seed" => {
                    parsed.seed = Some(value()?.parse().map_err(|_| "--seed needs a number")?);
                }
                "--version" => parsed.version = true,
                "-h" | "--help" => parsed.help = true,
                other => return Err(format!("unknown argument {other}")),
            }
        }
        if parsed.demo.is_none() && (parsed.pool.is_some() || parsed.seed.is_some()) {
            return Err("--pool and --seed need --demo".into());
        }
        if parsed.demo.is_some() && parsed.file.is_some() {
            return Err("--file cannot be combined with --demo".into());
        }
        Ok(parsed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Args, String> {
        Args::parse(args.iter().map(|s| s.to_string()))
    }

    #[test]
    fn no_arguments() {
        assert_eq!(parse(&[]).unwrap(), Args::default());
    }

    #[test]
    fn demo_with_options() {
        let args = parse(&["--demo", "a.json", "--pool", "99", "--seed", "7"]).unwrap();
        assert_eq!(args.demo, Some("a.json".into()));
        assert_eq!(args.pool, Some(42), "clamped to a full draft");
        assert_eq!(args.seed, Some(7));
    }

    #[test]
    fn python_short_options() {
        let args = parse(&["-f", "Player.log", "-d", "MTGA_Data", "--offline"]).unwrap();
        assert_eq!(args.file, Some("Player.log".into()));
        assert_eq!(args.data, Some("MTGA_Data".into()));
        assert!(args.offline);
    }

    #[test]
    fn errors() {
        assert!(parse(&["--demo"]).is_err());
        assert!(parse(&["--demo", "a", "--pool", "x"]).is_err());
        assert!(parse(&["--pool", "3"]).is_err());
        assert!(parse(&["--demo", "a", "--file", "b"]).is_err());
        assert!(parse(&["--nope"]).is_err());
        assert!(parse(&["--help"]).unwrap().help);
    }
}
