//! Command-line parsing. Moulet is a tray app, so the surface stays tiny:
//! no subcommands, just switches for development and autostart.

/// Parsed command-line switches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Args {
    /// Do not install the mouse hook (UI/tray testing without interception).
    pub no_hook: bool,
    /// Start hidden in the tray instead of showing the settings window.
    pub hidden: bool,
    /// Print usage and exit.
    pub help: bool,
}

pub const USAGE: &str = "\
Usage: moulet [--no-hook] [--hidden]

Options:
      --no-hook, -nohook       Run without installing the mouse hook
      --hidden                 Start in the system tray without showing the window
      --interactive, -i        Show the settings window on startup (default)
  -h, --help                   Show this help";

/// Parse arguments (including the program name as the first item).
pub fn parse<I>(args: I) -> Result<Args, String>
where
    I: IntoIterator<Item = String>,
{
    let mut parsed = Args::default();
    for arg in args.into_iter().skip(1) {
        match arg.as_str() {
            "--no-hook" | "-nohook" => parsed.no_hook = true,
            "--hidden" => parsed.hidden = true,
            "--interactive" | "-interactive" | "-i" => parsed.hidden = false,
            "-h" | "--help" => parsed.help = true,
            other => return Err(format!("unknown argument '{other}'\n{USAGE}")),
        }
    }
    Ok(parsed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_str(s: &str) -> Result<Args, String> {
        parse(std::iter::once("moulet".to_owned()).chain(s.split_whitespace().map(str::to_owned)))
    }

    #[test]
    fn defaults_are_hooked_and_visible() {
        assert_eq!(parse_str("").unwrap(), Args::default());
    }

    #[test]
    fn switches_are_recognized() {
        let args = parse_str("--no-hook --hidden").unwrap();
        assert!(args.no_hook);
        assert!(args.hidden);
        assert!(parse_str("-nohook").unwrap().no_hook);
        assert!(!parse_str("--hidden -i").unwrap().hidden);
        assert!(parse_str("-h").unwrap().help);
        assert!(parse_str("--help").unwrap().help);
    }

    #[test]
    fn unknown_argument_is_rejected_with_usage() {
        let err = parse_str("--bogus").unwrap_err();
        assert!(err.contains("unknown argument '--bogus'"));
        assert!(err.contains("Usage:"));
    }
}
