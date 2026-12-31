use std::fs;
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum SourceIdentity {
    File(FileRevision),
    // Preserve the exact path bytes, even when its parent isn't UTF-8. A
    // path alone is only usable together with an unchanged target revision.
    Unresolved(Vec<u8>),
}

impl SourceIdentity {
    pub fn read(run: &Path, source: &str) -> Self {
        // Flow reports its input path relative to the working directory.
        // Also accept run-relative sources in self-contained manifests.
        let path = Path::new(source);
        let canonical = path.canonicalize().or_else(|error| {
            if path.is_relative() && error.kind() == std::io::ErrorKind::NotFound {
                run.join(path).canonicalize()
            } else {
                Err(error)
            }
        });
        if let Ok(path) = &canonical
            && let Ok(revision) = FileRevision::read(path)
        {
            return Self::File(revision);
        }
        let path = canonical
            .unwrap_or_else(|_| std::path::absolute(path).unwrap_or_else(|_| path.to_owned()));
        Self::Unresolved(path.as_os_str().as_encoded_bytes().to_vec())
    }

    pub fn display_path(&self) -> std::borrow::Cow<'_, str> {
        match self {
            Self::File(revision) => revision.path.to_string_lossy(),
            Self::Unresolved(path) => String::from_utf8_lossy(path),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct FileRevision {
    pub path: PathBuf,
    size: u64,
    modified: std::time::SystemTime,
    #[cfg(unix)]
    identity: (u64, u64),
}

impl FileRevision {
    pub fn read(path: &Path) -> Result<Self> {
        Self::from_metadata(path, &fs::metadata(path)?)
    }

    fn from_metadata(path: &Path, meta: &fs::Metadata) -> Result<Self> {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        ensure!(meta.is_file(), "Expected a regular file");
        Ok(Self {
            path: path.to_owned(),
            size: meta.len(),
            modified: meta.modified()?,
            #[cfg(unix)]
            identity: (meta.dev(), meta.ino()),
        })
    }

    pub fn check_target(&self, run: &Path, target: &str) -> Result<()> {
        let path = resolve_review_target(run, target)?;
        ensure!(Self::read(&path)? == *self, "Target changed");
        Ok(())
    }

    pub fn open(&self) -> Result<fs::File> {
        let file = fs::File::open(&self.path)?;
        ensure!(
            Self::from_metadata(&self.path, &file.metadata()?)? == *self,
            "Target changed"
        );
        Ok(file)
    }
}

/// 校验 photo-flow run 里的 target：拒绝绝对路径和 `..`，要求符号链接解析后
/// 仍在 run 目录内，并且必须是存在的普通文件。成功时返回规范化绝对路径。
/// 只读，不创建或修改任何文件。
pub(crate) fn resolve_review_target(run_dir: &Path, target: &str) -> Result<PathBuf> {
    inspect_target(run_dir, target)?
        .0
        .with_context(|| format!("target does not exist: {target}"))
}

#[derive(Debug, PartialEq, Eq, Hash)]
pub(crate) enum TargetKey {
    Path(PathBuf),
    #[cfg(unix)]
    File(u64, u64),
}

// 缺片可逐项隔离。路径越界、悬空链接和其他访问错误仍然拒绝刷新。
pub(crate) fn inspect_target(run_dir: &Path, target: &str) -> Result<(Option<PathBuf>, TargetKey)> {
    validate_target(target)?;

    let run_root = fs::canonicalize(run_dir)
        .with_context(|| format!("cannot resolve run directory: {}", run_dir.display()))?;
    let target_path = run_dir.join(target);
    ensure_inside(&run_root, &target_path, target)?;

    let metadata = match fs::metadata(&target_path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            // 最近的已存在祖先必须是可解析的目录，不能把断链当作普通缺片。
            for ancestor in target_path.ancestors() {
                match ancestor.symlink_metadata() {
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                    Ok(_) if ancestor.is_dir() => return Ok((None, TargetKey::Path(target_path))),
                    _ => break,
                }
            }
            return Err(e).with_context(|| format!("cannot resolve target path: {target}"));
        }
        result => result.with_context(|| format!("target is not accessible: {target}"))?,
    };
    if !metadata.is_file() {
        bail!("target is not a regular file: {target}");
    }
    let canonical = fs::canonicalize(&target_path)
        .with_context(|| format!("cannot resolve target path: {target}"))?;
    if !canonical.starts_with(&run_root) {
        bail!("target resolves outside the run directory: {target}");
    }
    #[cfg(unix)]
    let key = {
        use std::os::unix::fs::MetadataExt;
        TargetKey::File(metadata.dev(), metadata.ino())
    };
    #[cfg(not(unix))]
    let key = TargetKey::Path(canonical.clone());
    Ok((Some(canonical), key))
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
