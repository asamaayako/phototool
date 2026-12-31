//! photo-review 命令行入口。manifest 解析失败在创建窗口前退出。

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow};
use clap::Parser;

#[derive(Parser, Debug)]
#[command(
    name = "photo-review",
    version,
    about = "原生 GUI 微调 photo-flow 成片、评分并导出",
    long_about = "读取 version 1 manifest.json。仅对 after 调整曝光、对比度、饱和度、色温、色调和锐度，并可用液化画笔手动推移像素。Score after 用内嵌 NIMA 评分。Export (A) 将全尺寸 JPEG 去重导出到可编辑的 --dest（默认 rundata/favorites），Reject (R) 不导出。首次导出时才创建目录，不向 stdout 输出复制路径。\n\n仅允许 run 内有效的成功项，输出目录必须在 run 外。正常关闭退出 0，参数、清单或 GUI 启动失败退出 2。"
)]
pub struct Args {
    /// photo-flow run 目录（必须包含 version 1 的 manifest.json）
    #[arg(value_name = "RUN_DIR")]
    pub run_dir: PathBuf,

    /// 初始导出目录，相对路径以进程工作目录为基准
    #[arg(long, value_name = "DIR", default_value = "rundata/favorites")]
    pub dest: String,
}

fn run_name(run_dir: &Path) -> String {
    run_dir
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| run_dir.display().to_string())
}

pub fn run(args: Args) -> Result<u8> {
    let items = crate::load_manifest(&args.run_dir)?;
    let title = format!("photo-review - {}", run_name(&args.run_dir));
    let state = crate::ReviewState::new(args.run_dir, items);

    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title(title)
            .with_inner_size([1280.0, 900.0]),
        ..Default::default()
    };
    eframe::run_native(
        "photo-review",
        options,
        Box::new(|cc| {
            let app = crate::ReviewApp::with_dest(cc, state, args.dest);
            if std::env::var_os("PHOTOTOOL_REVIEW_PIPE").is_some() {
                app.watch_launcher(cc.egui_ctx.clone(), std::io::stdin())?;
            }
            Ok(Box::new(app))
        }),
    )
    .map_err(|error| anyhow!("failed to start native GUI: {error}"))
    .with_context(|| "photo-review GUI exited with an error")?;
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dest_is_an_initial_value_only() {
        assert_eq!(
            Args::try_parse_from(["photo-review", "run"]).unwrap().dest,
            "rundata/favorites"
        );
        let tmp = tempfile::tempdir().unwrap();
        let dest = tmp.path().join("new folder");
        let args = Args::try_parse_from(["photo-review", "run", "--dest", dest.to_str().unwrap()])
            .unwrap();
        assert_eq!(Path::new(&args.dest), dest);
        assert!(!dest.exists());
        assert!(Args::try_parse_from(["photo-review", "run", "--dest"]).is_err());
    }
}
