use std::fs;
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result, bail};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TargetRevision {
    pub path: PathBuf,
    size: u64,
    modified: std::time::SystemTime,
    #[cfg(unix)]
    identity: (u64, u64),
}

impl TargetRevision {
    pub fn read(path: &Path) -> Result<Self> {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        let meta = fs::metadata(path)?;
        Ok(Self {
            path: path.to_owned(),
            size: meta.len(),
            modified: meta.modified()?,
            #[cfg(unix)]
            identity: (meta.dev(), meta.ino()),
        })
    }
}

/// 校验 photo-flow run 里的 target：拒绝绝对路径和 `..`，要求符号链接解析后
/// 仍在 run 目录内，并且必须是存在的普通文件。成功时返回规范化绝对路径。
/// 只读，不创建或修改任何文件。
pub(crate) fn resolve_review_target(run_dir: &Path, target: &str) -> Result<PathBuf> {
    validate_target(target)?;

    let run_root = fs::canonicalize(run_dir)
        .with_context(|| format!("cannot resolve run directory: {}", run_dir.display()))?;
    let target_path = run_dir.join(target);
    ensure_inside(&run_root, &target_path, target)?;

    let metadata = fs::metadata(&target_path)
        .with_context(|| format!("target does not exist or is not accessible: {target}"))?;
    if !metadata.is_file() {
        bail!("target is not a regular file: {target}");
    }
    let canonical = fs::canonicalize(&target_path)
        .with_context(|| format!("cannot resolve target path: {target}"))?;
    if !canonical.starts_with(&run_root) {
        bail!("target resolves outside the run directory: {target}");
    }
    Ok(canonical)
}

fn validate_target(target: &str) -> Result<()> {
    if target.is_empty() {
        bail!("target is empty");
    }
    let path = Path::new(target);
    if path.is_absolute() {
        bail!("target must be relative to the run directory: {target}");
    }
    for component in path.components() {
        match component {
            Component::ParentDir => bail!("target must not contain '..': {target}"),
            Component::RootDir | Component::Prefix(_) => {
                bail!("target must be relative to the run directory: {target}")
            }
            Component::CurDir | Component::Normal(_) => {}
        }
    }
    Ok(())
}

fn ensure_inside(run_root: &Path, target_path: &Path, target: &str) -> Result<()> {
    if path_escapes(run_root, target_path) {
        bail!("target escapes the run directory through a symlink: {target}");
    }
    // canonicalize 对悬空符号链接会失败；额外解析最后一级链接，避免指向
    // run 外的悬空链接被当成普通缺失文件。
    if let Ok(link) = fs::read_link(target_path) {
        let resolved = if link.is_absolute() {
            link
        } else {
            target_path.parent().unwrap_or(run_root).join(link)
        };
        if path_escapes(run_root, &resolved) {
            bail!("target escapes the run directory through a symlink: {target}");
        }
    }
    Ok(())
}

fn path_escapes(run_root: &Path, path: &Path) -> bool {
    fs::canonicalize(path)
        .ok()
        .or_else(|| canonicalize_existing_ancestor(path))
        .is_some_and(|canonical| !canonical.starts_with(run_root))
}

fn canonicalize_existing_ancestor(path: &Path) -> Option<PathBuf> {
    let mut current = path.parent()?;
    loop {
        if let Ok(canonical) = fs::canonicalize(current) {
            return Some(canonical);
        }
        current = current.parent()?;
    }
}
