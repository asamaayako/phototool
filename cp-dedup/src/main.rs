//! cp-dedup 命令行入口。

use std::process::ExitCode;

use clap::Parser;

fn main() -> ExitCode {
    let args = cp_dedup::Args::parse();
    match cp_dedup::run(args) {
        Ok(code) => ExitCode::from(code),
        Err(error) => {
            eprintln!("cp-dedup: {error:#}");
            ExitCode::from(2)
        }
    }
}
