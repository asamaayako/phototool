//! photo-rate 命令行入口。

use std::process::ExitCode;

use clap::Parser;

fn main() -> ExitCode {
    photo_develop::stop::install_signals();
    let args = photo_rate::Args::parse();
    match photo_rate::run(args) {
        Ok(code) => ExitCode::from(code),
        Err(error) => {
            eprintln!("photo-rate: {error:#}");
            ExitCode::from(2)
        }
    }
}
