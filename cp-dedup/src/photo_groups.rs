//! Pick 与 Rate 共用的目标目录索引。一个小写 stem 占用整个 RAW/JPEG 组。
use std::collections::HashMap;
use std::fs;
#[cfg(unix)]
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

pub fn group_key(path: &Path) -> (PathBuf, String) {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    (
        parent.canonicalize().unwrap_or_else(|_| parent.to_owned()),
        stem(path),
    )
}

/// 收齐整批路径，保留各组及成员首次出现的顺序，忽略重复列出的同一文件。
pub fn source_groups(paths: Vec<PathBuf>) -> Vec<Vec<PathBuf>> {
    let mut indices = HashMap::new();
    let mut groups: Vec<Vec<PathBuf>> = Vec::new();
    for mut path in paths {
        // 在不区分大小写的卷上，X.ARW 与 x.CR3 可能列出同一张 X.JPG / x.JPG。
        // 只校正普通文件的实际拼法，不把链接路径换成其指向的文件。
        if path.symlink_metadata().is_ok_and(|m| m.is_file())
            && let Ok(real) = path.canonicalize()
            && let Some(name) = real.file_name()
        {
            path.set_file_name(name);
        }
        let index = indices.entry(group_key(&path)).or_insert_with(|| {
            groups.push(Vec::new());
            groups.len() - 1
        });
        let group = &mut groups[*index];
        if !group.iter().any(|p| p.file_name() == path.file_name()) {
            group.push(path);
        }
    }
    groups
}

fn stem(path: &Path) -> String {
    path.file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .to_lowercase()
}

pub fn supported(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| {
        ["arw", "cr2", "cr3", "jpg", "jpeg"]
            .iter()
            .any(|ext| e.eq_ignore_ascii_case(ext))
    })
}

fn target(dir: &Path, name: &Path, index: u32) -> PathBuf {
    let mut base = name.file_stem().unwrap().to_owned();
    if index != 0 {
        base.push(format!("_{index}"));
    }
    base.push(".");
    base.push(name.extension().unwrap());
    dir.join(base)
}

pub struct PhotoDir {
    dir: PathBuf,
    occupied: HashMap<String, Vec<PathBuf>>,
    // macOS/Linux 上锁住目录直至本批发布完毕，防止两进程各用不同扩展名抢到同一 stem。
    #[cfg(unix)]
    _lock: Option<File>,
}

impl PhotoDir {
    pub fn open(dir: &Path, dry_run: bool) -> Result<Self> {
        #[cfg(unix)]
        let lock = if dry_run {
            None
        } else {
            let file = File::open(dir)?;
            file.lock()
                .with_context(|| format!("锁定照片目录失败：{}", dir.display()))?;
            Some(file)
        };
        let mut occupied = HashMap::<String, Vec<PathBuf>>::new();
        match fs::read_dir(dir) {
            Ok(entries) => {
                for entry in entries {
                    let path = entry?.path();
                    // 同名目录、活链接和悬挂链接也占位，不能只看普通文件。
                    if supported(&path) {
                        occupied.entry(stem(&path)).or_default().push(path);
                    }
                }
            }
            Err(e) if dry_run && e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        Ok(Self {
            dir: dir.to_owned(),
            occupied,
            #[cfg(unix)]
            _lock: lock,
        })
    }

    /// names 为同组的期望文件名（可含父目录）。只有成员集合完整相等才询问是否可复用。
    pub fn plan(
        &mut self,
        names: &[PathBuf],
        mut reusable: impl FnMut(&[PathBuf]) -> Result<bool>,
    ) -> Result<(Vec<PathBuf>, bool)> {
        for index in 0..=u32::MAX {
            let paths: Vec<_> = names
                .iter()
                .map(|name| target(&self.dir, name, index))
                .collect();
            let key = stem(&paths[0]);
            if let Some(existing) = self.occupied.get(&key) {
                if existing.len() == paths.len()
                    && paths.iter().all(|p| existing.contains(p))
                    && reusable(&paths)?
                {
                    return Ok((paths, true));
                }
            } else {
                // 试运行也保留本批已分配的 stem。发生发布碰撞时下次整组续号。
                self.occupied.insert(key, Vec::new());
                return Ok((paths, false));
            }
        }
        bail!("没有可用的组名：{}", names[0].display())
    }
}

/// 只有首个成员就发生碰撞才允许整组重选。部分发布后绝不单独给剩余成员续号。
pub fn publish_group(
    sources: &[PathBuf],
    targets: &[PathBuf],
    mut publish: impl FnMut(usize, &Path) -> io::Result<()>,
) -> Result<bool> {
    // 暂存期间也可能有不参与目录锁的写入者占用后续成员，发布前先复查。
    for dst in targets {
        match dst.symlink_metadata() {
            Ok(_) => return Ok(false),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => {
                return Err(e).with_context(|| format!("检查目标路径失败：{}", dst.display()));
            }
        }
    }
    for (i, dst) in targets.iter().enumerate() {
        if let Err(err) = publish(i, dst) {
            if i == 0 && err.kind() == io::ErrorKind::AlreadyExists {
                return Ok(false);
            }
            return Err(err).with_context(|| {
                format!(
                    "发布失败：{} -> {}，已发布 {:?}，未发布 {:?}",
                    sources[i].display(),
                    dst.display(),
                    &targets[..i],
                    &sources[i..]
                )
            });
        }
    }
    Ok(true)
}
