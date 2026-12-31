//! arw-focus 命令行入口。

use std::process::ExitCode;

use clap::Parser;

fn main() -> ExitCode {
    let args = arw_focus::Args::parse();
    match arw_focus::run(args) {
        Ok(code) => ExitCode::from(code),
        Err(error) => {
            eprintln!("arw-focus: {error:#}");
            ExitCode::from(2)
        }
    }
}
