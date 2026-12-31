//! photo-retouch 命令行入口。

use std::process::ExitCode;

use clap::Parser;

fn main() -> ExitCode {
    let args = photo_retouch::Args::parse();
    match photo_retouch::run(args) {
        Ok(code) => ExitCode::from(code),
        Err(error) => {
            eprintln!("photo-retouch: {error:#}");
            ExitCode::from(2)
        }
    }
}
