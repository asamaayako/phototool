//! phototool entry point: GUI launcher, or headless tool worker when
//! `PHOTOTOOL_WORKER` is set.

use std::process::ExitCode;

fn print_help() {
    println!(
        "phototool {version}
Native GUI for the phototool workspace

USAGE:
    phototool
    PHOTOTOOL_WORKER=<tool> phototool [TOOL ARGS...]

TOOLS:
    arw-focus, cp-dedup, photo-develop, photo-rate, photo-retouch, photo-flow, photo-review

With no arguments, opens the GUI. The Pipeline tab runs pick.sh, flow.sh and
review.sh from the repository or release-package root; the tool tabs expose
each CLI. PHOTOTOOL_WORKER passes arguments and exit status through to one tool.

Review opens a native window. Adjust exposure, contrast, saturation, temperature,
tint and sharpness, then Liquify, Heal and Dodge & Burn on After. Score after uses NIMA. Export (A) saves
full-size JPEGs with cp-dedup naming in --dest (default rundata/favorites). Review
does not print paths to stdout for copying. Both launch paths accept --state PATH.
Local plain-text <run>.review.json beside the run stores IDs, target fingerprints
(including absolute paths), decisions, sliders and strokes. Only matching IDs and
fingerprints restore. Scores and export notices expire. State must stay outside
the run. Inputs, thumbnails, manifest and targets remain unchanged.
For tool help:
    PHOTOTOOL_WORKER=photo-retouch phototool --help",
        version = env!("CARGO_PKG_VERSION")
    );
}

fn main() -> ExitCode {
    if let Some(code) = phototool::run_from_env() {
        return ExitCode::from(code);
    }

    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if args.len() == 1 {
        match args[0].to_str() {
            Some("-h" | "--help") => {
                print_help();
                return ExitCode::SUCCESS;
            }
            Some("-V" | "--version") => {
                println!("phototool {}", env!("CARGO_PKG_VERSION"));
                return ExitCode::SUCCESS;
            }
            _ => {}
        }
    }
    if let Some(arg) = args.first() {
        eprintln!("phototool: unexpected argument: {}", arg.to_string_lossy());
        eprintln!("Try 'phototool --help' for usage.");
        return ExitCode::from(2);
    }

    match phototool::gui::run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("phototool: {error:#}");
            ExitCode::from(2)
        }
    }
}
