//! Headless worker entry: `PHOTOTOOL_WORKER=<crate>` runs one tool's library
//! `Args`/`run` in this process, keeping ORT and GUI state out of the launcher.

use std::ffi::OsString;

use clap::Parser;

use crate::form::Tool;

pub const WORKER_ENV: &str = "PHOTOTOOL_WORKER";
pub(crate) const STOP_PIPE: &str = "PHOTOTOOL_STOP_PIPE";

pub(crate) fn cooperative(tool: Tool) -> bool {
    matches!(
        tool,
        Tool::PhotoDevelop | Tool::PhotoRate | Tool::PhotoRetouch
    )
}

pub enum ParsedTool {
    ArwFocus(arw_focus::Args),
    CpDedup(cp_dedup::Args),
    PhotoDevelop(photo_develop::Args),
    PhotoRate(photo_rate::Args),
    PhotoRetouch(photo_retouch::Args),
    PhotoFlow(photo_flow::Args),
    PhotoReview(photo_review::Args),
}

fn argv(tool: Tool, args: &[OsString]) -> Vec<OsString> {
    let mut argv = Vec::with_capacity(args.len() + 1);
    argv.push(OsString::from(tool.crate_name()));
    argv.extend(args.iter().cloned());
    argv
}

/// Parse worker arguments with the selected tool's own clap command.
pub fn parse_tool_args(tool: Tool, args: &[OsString]) -> Result<ParsedTool, clap::Error> {
    let argv = argv(tool, args);
    match tool {
        Tool::ArwFocus => arw_focus::Args::try_parse_from(argv).map(ParsedTool::ArwFocus),
        Tool::CpDedup => cp_dedup::Args::try_parse_from(argv).map(ParsedTool::CpDedup),
        Tool::PhotoDevelop => {
            photo_develop::Args::try_parse_from(argv).map(ParsedTool::PhotoDevelop)
        }
        Tool::PhotoRate => photo_rate::Args::try_parse_from(argv).map(ParsedTool::PhotoRate),
        Tool::PhotoRetouch => {
            photo_retouch::Args::try_parse_from(argv).map(ParsedTool::PhotoRetouch)
        }
        Tool::PhotoFlow => photo_flow::Args::try_parse_from(argv).map(ParsedTool::PhotoFlow),
        Tool::PhotoReview => photo_review::Args::try_parse_from(argv).map(ParsedTool::PhotoReview),
    }
}

fn finish(tool: Tool, result: anyhow::Result<u8>) -> u8 {
    match result {
        Ok(code) => code,
        Err(error) => {
            eprintln!("{}: {error:#}", tool.crate_name());
            2
        }
    }
}

fn run_parsed(parsed: ParsedTool) -> u8 {
    match parsed {
        ParsedTool::ArwFocus(args) => finish(Tool::ArwFocus, arw_focus::run(args)),
        ParsedTool::CpDedup(args) => finish(Tool::CpDedup, cp_dedup::run(args)),
        ParsedTool::PhotoDevelop(args) => finish(Tool::PhotoDevelop, photo_develop::run(args)),
        ParsedTool::PhotoRate(args) => finish(Tool::PhotoRate, photo_rate::run(args)),
        ParsedTool::PhotoRetouch(args) => finish(Tool::PhotoRetouch, photo_retouch::run(args)),
        ParsedTool::PhotoFlow(args) => finish(Tool::PhotoFlow, photo_flow::run(args)),
        ParsedTool::PhotoReview(args) => finish(Tool::PhotoReview, photo_review::run(args)),
    }
}

/// Run one already-identified tool with the given argv tail.
pub fn run_tool(tool: Tool, args: Vec<OsString>) -> u8 {
    match parse_tool_args(tool, &args) {
        Ok(parsed) => run_parsed(parsed),
        Err(error) => error.exit(),
    }
}

/// Run a tool named by the `PHOTOTOOL_WORKER` environment variable.
pub fn run_named(tool_name: &str, args: Vec<OsString>) -> u8 {
    match Tool::from_crate_name(tool_name) {
        Some(tool) => run_tool(tool, args),
        None => {
            eprintln!("phototool: unknown worker tool: {tool_name}");
            2
        }
    }
}

/// If `PHOTOTOOL_WORKER` is set, run that tool and return its exit code.
/// Returns `None` when the launcher should start the GUI.
pub fn run_from_env() -> Option<u8> {
    let name = std::env::var_os(WORKER_ENV)?;
    let name = name.to_string_lossy().into_owned();
    if Tool::from_crate_name(&name).is_some_and(cooperative) {
        photo_develop::stop::install_signals();
        // Only the direct worker owns the launcher pipe. Its detector child has null stdin.
        if std::env::var_os(STOP_PIPE).is_some()
            && std::env::var_os("PHOTO_RETOUCH_DETECT_WORKER").is_none()
        {
            std::thread::spawn(|| {
                use std::io::Read;
                let _ = std::io::stdin().read(&mut [0]);
                photo_develop::stop::request();
            });
        }
    }
    let args = std::env::args_os().skip(1).collect();
    Some(run_named(&name, args))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::form::Forms;

    fn sample_forms() -> Forms {
        let mut forms = Forms::default();
        forms.arw_focus.paths = "/tmp/input.ARW".to_owned();
        forms.cp_dedup.paths = "/tmp/input.jpg\n/tmp/destination".to_owned();
        forms.photo_review.run_dir = "/tmp/flow".to_owned();
        forms.photo_review.state = "/tmp/my state.json".to_owned();
        forms
    }

    #[test]
    fn every_tool_form_parses_in_worker_dispatch() {
        let forms = sample_forms();
        for tool in Tool::ALL {
            let args: Vec<OsString> = forms.args(tool).into_iter().map(OsString::from).collect();
            let parsed = parse_tool_args(tool, &args);
            assert!(
                parsed.is_ok(),
                "{} rejected its GUI args {args:?}: {:?}",
                tool.crate_name(),
                parsed.err()
            );
        }
    }

    #[test]
    fn photo_flow_jobs_use_cli_default_and_validation() {
        fn parse_jobs(jobs: &str) -> Result<u8, clap::Error> {
            let mut forms = Forms::default();
            forms.photo_flow.jobs = jobs.to_owned();
            let args: Vec<OsString> = forms
                .args(Tool::PhotoFlow)
                .into_iter()
                .map(OsString::from)
                .collect();
            let ParsedTool::PhotoFlow(parsed) = parse_tool_args(Tool::PhotoFlow, &args)? else {
                panic!("expected photo-flow worker");
            };
            Ok(parsed.jobs)
        }

        assert_eq!(parse_jobs("").unwrap(), 1);
        assert_eq!(parse_jobs("16").unwrap(), 16);
        assert!(parse_jobs("17").is_err());
    }

    #[test]
    fn photo_flow_force_and_face_wb_parse_independently() {
        let mut forms = Forms::default();
        assert!(!forms.photo_flow.force);
        for force in [false, true] {
            for face_wb in [true, false] {
                forms.photo_flow.force = force;
                forms.photo_flow.face_wb = face_wb;
                let args: Vec<OsString> = forms
                    .args(Tool::PhotoFlow)
                    .into_iter()
                    .map(OsString::from)
                    .collect();
                let ParsedTool::PhotoFlow(parsed) =
                    parse_tool_args(Tool::PhotoFlow, &args).unwrap()
                else {
                    panic!("expected photo-flow worker");
                };
                assert_eq!(parsed.force, force);
                assert_eq!(parsed.face_wb, face_wb);
            }
        }
    }

    #[test]
    fn worker_dispatch_runs_cp_dedup_without_a_display() {
        let unique = format!(
            "phototool-worker-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let root = std::env::temp_dir().join(unique);
        let source_dir = root.join("source");
        let destination = root.join("destination");
        std::fs::create_dir_all(&source_dir).unwrap();
        std::fs::create_dir_all(&destination).unwrap();
        let source = source_dir.join("photo.jpg");
        std::fs::write(&source, b"photo").unwrap();

        let args = vec![OsString::from(&source), OsString::from(&destination)];
        let code = run_tool(Tool::CpDedup, args);
        assert_eq!(code, 0);
        assert_eq!(
            std::fs::read(destination.join("photo.jpg")).unwrap(),
            b"photo"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn unknown_worker_name_is_an_error() {
        assert_eq!(run_named("not-a-tool", Vec::new()), 2);
    }
}
