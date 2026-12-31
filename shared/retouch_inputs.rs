//! Flow 预检和 Retouch 子进程必须以相同规则收集、排序、分组。
use std::collections::BTreeMap;
use std::io;
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result, bail};
use walkdir::WalkDir;

// 输出可能尚未创建。逐段解析已有目录和符号链接，再处理其后的 ..，
// 避免为检查路径而在输入树里创建文件或目录。
fn resolve_output(path: &Path) -> io::Result<PathBuf> {
    let mut resolved = PathBuf::new();
    for part in std::path::absolute(path)?.components() {
        match part {
            Component::ParentDir => {
                resolved.pop();
            }
            Component::Normal(name) => {
                resolved.push(name);
                match resolved.canonicalize() {
                    Ok(real) => resolved = real,
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                    Err(e) => return Err(e),
                }
            }
            _ => resolved.push(part),
        }
    }
    Ok(resolved)
}

pub fn check_output(paths: &[PathBuf], output: &Path) -> Result<()> {
    let out = resolve_output(output)
        .with_context(|| format!("解析输出目录失败：{}", output.display()))?;
    for input in paths.iter().filter(|path| path.is_dir()) {
        let dir = input
            .canonicalize()
            .with_context(|| format!("解析输入目录失败：{}", input.display()))?;
        if dir.starts_with(&out) || out.starts_with(&dir) {
            bail!(
                "输入目录 {} 和输出目录 {} 不能相同或互相包含，请选择独立的输出目录；单张图片可显式指定文件路径",
                input.display(),
                output.display()
            );
        }
    }
    Ok(())
}

// 锁文件在退出后保留，也能识别尚未写出清单的中断任务。
// 兼容没有锁文件的旧 run，不按 thumbs、.tmp 等通用目录名过滤。
fn is_flow_run(path: &Path) -> bool {
    path.join(".photo-flow.lock").is_file()
        || (path.join("manifest.json").is_file()
            && (path.join("retouched").is_dir() || path.join("thumbs").is_dir()))
}

#[derive(Debug, Clone)]
pub struct Group {
    pub files: Vec<PathBuf>,
}

pub fn raw_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            ["arw", "cr2", "cr3"]
                .iter()
                .any(|candidate| ext.eq_ignore_ascii_case(candidate))
        })
}

pub fn jpg_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("jpg") || ext.eq_ignore_ascii_case("jpeg"))
}

fn supported(path: &Path) -> bool {
    raw_extension(path) || jpg_extension(path)
}

pub fn group_key(path: &Path) -> (PathBuf, String) {
    let parent = path.parent().unwrap_or_else(|| Path::new("")).to_path_buf();
    let stem = path
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .to_lowercase();
    (parent, stem)
}

/// 仅在递归时剪掉已有 run。显式传入的单个文件仍可作为新一轮输入。
pub fn collect_groups(paths: &[PathBuf]) -> Result<Vec<Group>> {
    let mut map: BTreeMap<(PathBuf, String), Vec<PathBuf>> = BTreeMap::new();
    let mut add = |path: &Path| {
        map.entry(group_key(path))
            .or_default()
            .push(path.to_path_buf());
    };

    for input in paths {
        if input.is_file() {
            if supported(input) {
                add(input);
            } else {
                bail!("不支持的文件类型：{}", input.display());
            }
        } else if input.is_dir() {
            let root = input
                .canonicalize()
                .with_context(|| format!("解析输入目录失败：{}", input.display()))?;
            if root.ancestors().any(is_flow_run) {
                continue;
            }
            let entries = WalkDir::new(input)
                .sort_by_file_name()
                .into_iter()
                .filter_entry(|entry| !entry.file_type().is_dir() || !is_flow_run(entry.path()));
            for entry in entries {
                let entry = entry.with_context(|| format!("遍历失败：{}", input.display()))?;
                if entry.file_type().is_file() && supported(entry.path()) {
                    add(entry.path());
                }
            }
        } else {
            bail!("路径不存在：{}", input.display());
        }
    }

    let mut groups: Vec<Group> = map
        .into_values()
        .map(|mut files| {
            files.sort();
            files.dedup();
            Group { files }
        })
        .collect();
    groups.sort_by(|a, b| a.files[0].cmp(&b.files[0]));

    if groups.is_empty() {
        bail!("没有找到可修图的图片（支持 .arw/.cr2/.cr3/.jpg/.jpeg）");
    }
    Ok(groups)
}
