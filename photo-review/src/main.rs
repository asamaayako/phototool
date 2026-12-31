//! photo-review 命令行入口。manifest 解析失败在创建窗口前退出。

use std::process::ExitCode;

use clap::Parser;

fn main() -> ExitCode {
    let args = photo_review::Args::parse();
    match photo_review::run(args) {
        Ok(code) => ExitCode::from(code),
        Err(error) => {
            eprintln!("photo-review: {error:#}");
            ExitCode::from(2)
        }
    }
}
