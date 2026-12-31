//! photo-develop 命令行入口。

use std::process::ExitCode;

use clap::Parser;

fn main() -> ExitCode {
    photo_develop::stop::install_signals();
    let args = photo_develop::Args::parse();
    match photo_develop::run(args) {
        Ok(code) => ExitCode::from(code),
        Err(error) => {
            eprintln!("photo-develop: {error:#}");
            ExitCode::from(2)
        }
    }
}
