//! photo-review 命令行入口。manifest 解析失败在创建窗口前退出。

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow};
use clap::Parser;

#[derive(Parser, Debug)]
#[command(
    name = "photo-review",
    version,
    about = "原生 GUI 微调 photo-flow 成片、评分并导出",
    long_about = "读取 version 1 manifest.json。仅对 after 调整曝光、对比度、饱和度、色温、色调和锐度，依次应用全局调整（含锐化）、液化、修复和光影（Dodge & Burn）。Score after 用内嵌 NIMA 评分。Export (A) 将全尺寸 JPEG 去重导出到可编辑的 --dest（默认 rundata/favorites），Reject (R) 不导出。首次导出时才创建导出目录，不向 stdout 输出复制路径。\n\n本地明文状态默认在 run 同级的 <run 目录名>.review.json，保存 id、含绝对路径的来源与成片指纹、决策、滑块、三种笔画及隔离的旧编辑。重新打开时仅自动恢复 id、来源和成片均匹配的可用项。F5 可保留同源重新显影的编辑。换源时可迁移或丢弃旧编辑，不保存评分或导出提示。损坏或版本不支持时停用自动写回。不会改写输入、run、清单、缩略图或成片。仅允许 run 内有效的成功项，输出目录和状态文件必须在 run 外。正常关闭退出 0，参数、清单或 GUI 启动失败退出 2。"
)]
pub struct Args {
    /// photo-flow run 目录（必须包含 version 1 的 manifest.json）
    #[arg(value_name = "RUN_DIR")]
    pub run_dir: PathBuf,

    /// 初始导出目录，相对路径以进程工作目录为基准
    #[arg(long, value_name = "DIR", default_value = "rundata/favorites")]
    pub dest: String,

    /// 本地审阅状态文件，默认与 run 同级的 <run 目录名>.review.json，相对路径按进程工作目录解析，必须在 run 外
    #[arg(long, value_name = "PATH")]
    pub state: Option<PathBuf>,
}

fn run_name(run_dir: &Path) -> String {
    run_dir
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| run_dir.display().to_string())
}

pub fn run(args: Args) -> Result<u8> {
    let state = crate::ReviewState::load(&args.run_dir)?;
    let title = format!("photo-review - {}", run_name(&args.run_dir));
    // Reject invalid locations before opening a window. Filesystem access
    // errors disable autosave and remain visible while the user edits.
    let path = match crate::persistence::state_path(&args.run_dir, args.state.as_deref()) {
        Err(e) if !e.is::<std::io::Error>() => return Err(e),
        path => path,
    };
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
            let app = crate::ReviewApp::with_state_path(cc, state, args.dest, path);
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
    fn state_option_and_in_run_rejection_precede_gui_startup() {
        let dir = tempfile::tempdir().unwrap();
        let manifest = dir.path().join("manifest.json");
        let bytes = br#"{"version":1,"items":[]}"#;
        std::fs::write(&manifest, bytes).unwrap();
        let args = Args::try_parse_from([
            "photo-review",
            dir.path().to_str().unwrap(),
            "--state",
            manifest.to_str().unwrap(),
        ])
        .unwrap();
        assert_eq!(args.state.as_ref(), Some(&manifest));
        assert!(
            run(args)
                .unwrap_err()
                .to_string()
                .contains("outside the run")
        );
        assert_eq!(std::fs::read(manifest).unwrap(), bytes);
        assert!(Args::try_parse_from(["photo-review", "run", "--state"]).is_err());
        assert!(
            Args::try_parse_from(["photo-review", "run"])
                .unwrap()
                .state
                .is_none()
        );
    }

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
