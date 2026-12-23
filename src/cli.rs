//! Command line parsing and dispatch for the `rterm` binary.

use std::path::PathBuf;

use crate::palette::Palette;

/// Window backend selected on the command line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backend {
    Auto,
    Wayland,
    X11,
}

/// Requested `wl_shm` pixel format.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum FormatChoice {
    /// RGB565 when advertised by the compositor, otherwise ARGB8888.
    #[default]
    Auto,
    Rgb565,
    Argb8888,
}

/// Parsed command line options for a run of `rterm`.
#[derive(Clone, Debug, PartialEq)]
pub struct Options {
    pub backend: Backend,
    pub single_instance: bool,
    pub format: FormatChoice,
    pub cols: u16,
    pub rows: u16,
    pub font: Option<PathBuf>,
    pub font_px: Option<f32>,
    pub key_repeat: u32,
    pub normal_window: bool,
    pub palette: Palette,
    pub scale: Option<u32>,
    pub command: Vec<String>,
}

/// Top-level CLI action.
#[derive(Clone, Debug, PartialEq)]
pub enum CliAction {
    Run(Options),
    Help,
    Version,
}

pub const DEFAULT_COLS: u16 = 88;
pub const DEFAULT_ROWS: u16 = 22;

pub fn help_text() -> &'static str {
    "\
rterm - minimal CPU-only terminal host for Roxi

USAGE:
    rterm [OPTIONS] -e CMD [ARGS...]

OPTIONS:
    --backend=BACKEND     auto|wayland|x11 (default: auto)
    --format=FMT          Pixel format: auto|rgb565|argb8888 (default: auto)
    --single-instance     One window per session; replaces it on current workspace
    --cols N              Grid columns (default: 88; ignored with -f)
    --rows N              Grid rows (default: 22; ignored with -f)
    --font PATH           Monospace font file
    --font-px N           Base font size in logical pixels (default: 16)
    --color KEY=HEX       Palette colour, repeatable (foreground, background,
                          regular0-7, bright0-7, selection-*, jump-labels,
                          cursor, urls)
    --key-repeat N        Key repeat rate in events/sec, 0 disables (default: 25)
    --scale N             Integer HiDPI scale factor
    -f, --normal-window   Decorated resizable normal window, adapts to size
    -e CMD [ARGS...]      Command and arguments to run directly in the PTY
    -h, --help            Show this help
    -V, --version         Show version
"
}

/// Parse arguments without the program name.
pub fn parse_args(args: &[String]) -> Result<CliAction, String> {
    let mut backend = Backend::Auto;
    let mut single_instance = false;
    let mut format = FormatChoice::Auto;
    let mut cols = DEFAULT_COLS;
    let mut rows = DEFAULT_ROWS;
    let mut font = None;
    let mut font_px = None;
    let mut key_repeat = crate::repeat::DEFAULT_KEY_REPEAT;
    let mut normal_window = false;
    let mut palette = Palette::default();
    let mut scale = None;
    let mut command: Vec<String> = Vec::new();

    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        match arg {
            "-h" | "--help" => return Ok(CliAction::Help),
            "-V" | "--version" => return Ok(CliAction::Version),
            "-f" | "--normal-window" => normal_window = true,
            "--single-instance" => single_instance = true,
            "-e" => {
                if i + 1 >= args.len() {
                    return Err("missing command after -e".into());
                }
                command = args[i + 1..].to_vec();
                break;
            }
            "--backend" => {
                i += 1;
                let value = args
                    .get(i)
                    .ok_or_else(|| "missing value for --backend".to_string())?;
                backend = parse_backend(value)?;
            }
            _ if arg.starts_with("--backend=") => {
                backend = parse_backend(&arg["--backend=".len()..])?;
            }
            "--format" => {
                i += 1;
                let value = args
                    .get(i)
                    .ok_or_else(|| "missing value for --format".to_string())?;
                format = parse_format(value)?;
            }
            _ if arg.starts_with("--format=") => {
                format = parse_format(&arg["--format=".len()..])?;
            }
            "--cols" => {
                i += 1;
                let value = args
                    .get(i)
                    .ok_or_else(|| "missing value for --cols".to_string())?;
                cols = parse_u16(value, "--cols")?;
            }
            _ if arg.starts_with("--cols=") => {
                cols = parse_u16(&arg["--cols=".len()..], "--cols")?;
            }
            "--rows" => {
                i += 1;
                let value = args
                    .get(i)
                    .ok_or_else(|| "missing value for --rows".to_string())?;
                rows = parse_u16(value, "--rows")?;
            }
            _ if arg.starts_with("--rows=") => {
                rows = parse_u16(&arg["--rows=".len()..], "--rows")?;
            }
            "--font" => {
                i += 1;
                let value = args
                    .get(i)
                    .ok_or_else(|| "missing value for --font".to_string())?;
                font = Some(PathBuf::from(value));
            }
            _ if arg.starts_with("--font=") => {
                font = Some(PathBuf::from(&arg["--font=".len()..]));
            }
            "--font-px" => {
                i += 1;
                let value = args
                    .get(i)
                    .ok_or_else(|| "missing value for --font-px".to_string())?;
                font_px = Some(parse_font_px(value)?);
            }
            _ if arg.starts_with("--font-px=") => {
                font_px = Some(parse_font_px(&arg["--font-px=".len()..])?);
            }
            _ if arg.starts_with("--color=") => {
                palette.apply_assignment(&arg["--color=".len()..])?;
            }
            "--color" => {
                i += 1;
                let value = args
                    .get(i)
                    .ok_or_else(|| "missing value for --color".to_string())?;
                palette.apply_assignment(value)?;
            }
            "--key-repeat" => {
                i += 1;
                let value = args
                    .get(i)
                    .ok_or_else(|| "missing value for --key-repeat".to_string())?;
                key_repeat = parse_key_repeat(value)?;
            }
            _ if arg.starts_with("--key-repeat=") => {
                key_repeat = parse_key_repeat(&arg["--key-repeat=".len()..])?;
            }
            "--scale" => {
                i += 1;
                let value = args
                    .get(i)
                    .ok_or_else(|| "missing value for --scale".to_string())?;
                scale = Some(parse_scale(value)?);
            }
            _ if arg.starts_with("--scale=") => {
                scale = Some(parse_scale(&arg["--scale=".len()..])?);
            }
            _ => return Err(format!("unknown argument '{arg}'")),
        }
        i += 1;
    }

    if command.is_empty() {
        return Err("missing command: use -e CMD [ARGS...]".into());
    }
    if command[0].is_empty() {
        return Err("command must not be empty".into());
    }

    Ok(CliAction::Run(Options {
        backend,
        single_instance,
        format,
        cols,
        rows,
        font,
        font_px,
        key_repeat,
        normal_window,
        palette,
        scale,
        command,
    }))
}

fn parse_backend(value: &str) -> Result<Backend, String> {
    match value {
        "auto" => Ok(Backend::Auto),
        "wayland" => Ok(Backend::Wayland),
        "x11" => Ok(Backend::X11),
        other => Err(format!(
            "unsupported backend '{other}' (expected auto, wayland or x11)"
        )),
    }
}

fn parse_format(value: &str) -> Result<FormatChoice, String> {
    match value {
        "auto" => Ok(FormatChoice::Auto),
        "rgb565" => Ok(FormatChoice::Rgb565),
        "argb8888" => Ok(FormatChoice::Argb8888),
        other => Err(format!(
            "unsupported format '{other}' (expected auto, rgb565 or argb8888)"
        )),
    }
}

fn parse_u16(value: &str, flag: &str) -> Result<u16, String> {
    let parsed: u16 = value
        .parse()
        .map_err(|_| format!("invalid value '{value}' for {flag}"))?;
    if parsed == 0 {
        return Err(format!("{flag} must be greater than zero"));
    }
    Ok(parsed)
}

fn parse_font_px(value: &str) -> Result<f32, String> {
    let parsed: f32 = value
        .parse()
        .map_err(|_| format!("invalid value '{value}' for --font-px"))?;
    if !parsed.is_finite() || parsed <= 0.0 {
        return Err("--font-px must be a positive finite number".into());
    }
    Ok(parsed)
}

fn parse_key_repeat(value: &str) -> Result<u32, String> {
    value
        .parse()
        .map_err(|_| format!("invalid value '{value}' for --key-repeat"))
}

fn parse_scale(value: &str) -> Result<u32, String> {
    let parsed: u32 = value
        .parse()
        .map_err(|_| format!("invalid value '{value}' for --scale"))?;
    if parsed == 0 {
        return Err("--scale must be greater than zero".into());
    }
    Ok(parsed)
}

/// Run the binary from process arguments and return the process exit code.
pub fn run() -> i32 {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match parse_args(&args) {
        Ok(CliAction::Help) => {
            print!("{}", help_text());
            0
        }
        Ok(CliAction::Version) => {
            println!("rterm {}", env!("CARGO_PKG_VERSION"));
            0
        }
        Ok(CliAction::Run(options)) => match crate::host::run(&options) {
            Ok(()) => 0,
            Err(err) => {
                eprintln!("rterm: {err}");
                1
            }
        },
        Err(err) => {
            eprintln!("rterm: {err}");
            eprintln!("Try 'rterm --help' for usage.");
            2
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn parses_defaults_and_command_arguments_verbatim() {
        let action = parse_args(&args(&["-e", "roxi", "-show", "drun"])).unwrap();
        let CliAction::Run(opts) = action else {
            panic!("expected Run");
        };
        assert_eq!(opts.backend, Backend::Auto);
        assert_eq!(opts.format, FormatChoice::Auto);
        assert_eq!(opts.cols, 88);
        assert_eq!(opts.rows, 22);
        assert_eq!(opts.key_repeat, crate::repeat::DEFAULT_KEY_REPEAT);
        assert!(!opts.normal_window);
        assert_eq!(opts.palette, Palette::default());
        assert_eq!(opts.command, vec!["roxi", "-show", "drun"]);
    }

    #[test]
    fn parses_both_backend_forms_and_options() {
        for form in [
            args(&[
                "--backend=wayland",
                "--cols",
                "80",
                "--rows=24",
                "--scale",
                "2",
                "--single-instance",
                "-e",
                "cat",
            ]),
            args(&[
                "--backend",
                "x11",
                "--cols=80",
                "--rows",
                "24",
                "--scale=2",
                "--single-instance",
                "-e",
                "cat",
            ]),
        ] {
            let action = parse_args(&form).unwrap();
            let CliAction::Run(opts) = action else {
                panic!("expected Run");
            };
            assert_eq!(opts.format, FormatChoice::Auto);
            assert_eq!(opts.cols, 80);
            assert_eq!(opts.rows, 24);
            assert_eq!(opts.scale, Some(2));
            assert!(opts.single_instance);
            assert_eq!(opts.command, vec!["cat"]);
        }
    }

    #[test]
    fn parses_font_px_in_both_forms() {
        for form in [
            args(&["--font-px", "11.5", "-e", "true"]),
            args(&["--font-px=11.5", "-e", "true"]),
        ] {
            let action = parse_args(&form).unwrap();
            let CliAction::Run(opts) = action else {
                panic!("expected Run");
            };
            assert_eq!(opts.font_px, Some(11.5));
        }
    }

    #[test]
    fn parses_key_repeat_in_both_forms_and_allows_zero() {
        for (form, expected) in [
            (args(&["--key-repeat", "40", "-e", "true"]), 40),
            (args(&["--key-repeat=0", "-e", "true"]), 0),
        ] {
            let action = parse_args(&form).unwrap();
            let CliAction::Run(opts) = action else {
                panic!("expected Run");
            };
            assert_eq!(opts.key_repeat, expected);
        }
        assert!(parse_args(&args(&["--key-repeat", "fast", "-e", "true"])).is_err());
        assert!(parse_args(&args(&["--key-repeat", "-1", "-e", "true"])).is_err());
    }

    #[test]
    fn parses_repeatable_color_flags() {
        let action = parse_args(&args(&[
            "--color",
            "foreground=cdd6f4",
            "--color=background=1e1e2e",
            "--color",
            "regular0=#45475a",
            "--color",
            "cursor=1e1e2e,f5e0dc",
            "-e",
            "true",
        ]))
        .unwrap();
        let CliAction::Run(opts) = action else {
            panic!("expected Run");
        };
        assert_eq!(
            opts.palette.foreground,
            crate::render::Rgb::new(0xcd, 0xd6, 0xf4)
        );
        assert_eq!(
            opts.palette.background,
            crate::render::Rgb::new(0x1e, 0x1e, 0x2e)
        );
        assert_eq!(
            opts.palette.ansi[0],
            crate::render::Rgb::new(0x45, 0x47, 0x5a)
        );
        assert_eq!(
            opts.palette.cursor_bg,
            Some(crate::render::Rgb::new(0xf5, 0xe0, 0xdc))
        );
        assert!(parse_args(&args(&["--color", "nope=000000", "-e", "true"])).is_err());
        assert!(parse_args(&args(&["--color", "foreground=zzz", "-e", "true"])).is_err());
        assert!(parse_args(&args(&["--color", "-e", "true"])).is_err());
    }

    #[test]
    fn parses_normal_window_flag() {
        for flag in ["-f", "--normal-window"] {
            let action = parse_args(&args(&[flag, "-e", "true"])).unwrap();
            let CliAction::Run(opts) = action else {
                panic!("expected Run");
            };
            assert!(opts.normal_window);
        }
    }

    #[test]
    fn parses_format_choices() {
        for (value, expected) in [
            ("auto", FormatChoice::Auto),
            ("rgb565", FormatChoice::Rgb565),
            ("argb8888", FormatChoice::Argb8888),
        ] {
            let action = parse_args(&args(&["--format", value, "-e", "true"])).unwrap();
            let CliAction::Run(opts) = action else {
                panic!("expected Run");
            };
            assert_eq!(opts.format, expected);
        }
        let action = parse_args(&args(&["--format=rgb565", "-e", "true"])).unwrap();
        let CliAction::Run(opts) = action else {
            panic!("expected Run");
        };
        assert_eq!(opts.format, FormatChoice::Rgb565);
        assert!(parse_args(&args(&["--format=bad", "-e", "true"])).is_err());
    }

    #[test]
    fn rejects_unsupported_backend_and_missing_command() {
        let err = parse_args(&args(&["--backend=fbdev", "-e", "true"])).unwrap_err();
        assert!(err.contains("unsupported backend"));
        let err = parse_args(&args(&["--backend", "tty", "-e", "true"])).unwrap_err();
        assert!(err.contains("unsupported backend"));
        let err = parse_args(&args(&["--cols", "80"])).unwrap_err();
        assert!(err.contains("missing command"));
        let err = parse_args(&args(&["-e"])).unwrap_err();
        assert!(err.contains("missing command"));
    }

    #[test]
    fn rejects_bad_numbers_and_unknown_flags() {
        assert!(parse_args(&args(&["--cols", "0", "-e", "true"])).is_err());
        assert!(parse_args(&args(&["--rows", "abc", "-e", "true"])).is_err());
        assert!(parse_args(&args(&["--scale", "0", "-e", "true"])).is_err());
        assert!(parse_args(&args(&["--font-px", "0", "-e", "true"])).is_err());
        assert!(parse_args(&args(&["--font-px=-2", "-e", "true"])).is_err());
        assert!(parse_args(&args(&["--font-px", "nan", "-e", "true"])).is_err());
        assert!(parse_args(&args(&["--bogus", "-e", "true"])).is_err());
        assert_eq!(parse_args(&args(&["--help"])).unwrap(), CliAction::Help);
        assert_eq!(
            parse_args(&args(&["--version"])).unwrap(),
            CliAction::Version
        );
    }
}
