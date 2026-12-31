//! photo-flow 命令行入口。具体流程在库中实现，便于测试。

use std::process::ExitCode;

use clap::Parser;
use photo_flow::Args;

fn main() -> ExitCode {
    let args = Args::parse();
    match photo_flow::run(args) {
        Ok(code) => ExitCode::from(code),
        Err(error) => {
            eprintln!("photo-flow: {error:#}");
            ExitCode::from(2)
        }
    }
}
