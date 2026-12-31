//! Develop、Retouch、Rate 共用的发布和中断恢复约定。
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

#[path = "../../shared/staged_file.rs"]
mod staged_file;
pub use staged_file::{ReadyFile, StagedFile, same_file};

/// 多文件发布前先写入完整的恢复说明。只有明确提交或确认没有发布任何成员时
/// 才移除标记。出错、panic 或进程中断默认保留，不按标记内容自动删除任何文件。
pub struct Pending {
    path: PathBuf,
    marker: ReadyFile,
}

impl Pending {
    /// 启动时若遇到正在提交的另一进程，先等它释放目录锁再确认。
    /// 已经持有独占锁的调用方直接用 check，避免重复加锁。
    pub fn check_on_start(directory: &Path, name: &str) -> Result<()> {
        let path = directory.join(name);
        #[cfg(unix)]
        let _lock = {
            match path.symlink_metadata() {
                Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
                Err(e) => {
                    return Err(e).with_context(|| format!("检查中断标记失败：{}", path.display()));
                }
                Ok(_) => {}
            }
            let file = fs::File::open(directory)?;
            file.lock_shared()?;
            file
        };
        Self::check(&path)
    }

    pub fn check(path: &Path) -> Result<()> {
        match path.symlink_metadata() {
            Ok(_) => bail!(
                "发现未完成的发布，操作已暂停。请核对源文件和目标文件，处理后再移走标记 {}",
                path.display()
            ),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e).with_context(|| format!("检查中断标记失败：{}", path.display())),
        }
    }

    pub fn begin(path: &Path, details: &str) -> Result<Self> {
        Self::check(path)?;
        let mut file = StagedFile::create(path)?;
        file.file().write_all(details.as_bytes())?;
        let marker = file.finish()?;
        marker
            .publish(path)
            .with_context(|| format!("发布中断标记失败：{}", path.display()))?;
        Ok(Self {
            path: path.to_owned(),
            marker,
        })
    }

    pub fn clear(self) -> Result<()> {
        self.marker.verify(&self.path)?;
        fs::remove_file(&self.path)
            .with_context(|| format!("移除中断标记失败：{}", self.path.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_writes_and_failed_io_never_claim_the_destination() {
        let tmp = tempfile::tempdir().unwrap();
        let dest = tmp.path().join("final.jpg");
        let mut failed = StagedFile::create(&dest).unwrap();
        failed.file().write_all(b"incomplete").unwrap();
        assert!(!dest.exists());
        drop(failed);
        assert!(StagedFile::create(&dest).unwrap().finish().is_err());
        assert_eq!(tmp.path().read_dir().unwrap().count(), 0);

        let mut staged = StagedFile::create(&dest).unwrap();
        staged.file().write_all(b"complete").unwrap();
        let ready = staged.finish().unwrap();
        assert!(!dest.exists());
        fs::write(&dest, b"concurrent writer").unwrap();
        assert_eq!(
            ready.publish(&dest).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        drop(ready);
        assert_eq!(fs::read(&dest).unwrap(), b"concurrent writer");
        assert_eq!(tmp.path().read_dir().unwrap().count(), 1);
    }

    #[test]
    fn truncated_stage_cannot_be_published() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("image.jpg");
        let mut staging = StagedFile::create(&dest).unwrap();
        staging.file().write_all(b"image").unwrap();
        let handle = staging.file().try_clone().unwrap();
        let ready = staging.finish().unwrap();
        handle.set_len(0).unwrap();
        assert!(ready.publish(&dest).is_err());
        assert!(!dest.exists());
        drop(ready);
        assert_eq!(dir.path().read_dir().unwrap().count(), 0);
    }

    #[cfg(unix)]
    #[test]
    fn replaced_staging_and_marker_names_never_grant_cleanup_rights() {
        let tmp = tempfile::tempdir().unwrap();
        let dest = tmp.path().join("result.jpg");
        let mut staging = StagedFile::create(&dest).unwrap();
        staging.file().write_all(b"ours").unwrap();
        let part = tmp
            .path()
            .read_dir()
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        fs::remove_file(&part).unwrap();
        fs::write(&part, b"theirs").unwrap();
        assert!(staging.finish().unwrap().publish(&dest).is_err());
        assert!(!dest.exists());
        assert_eq!(fs::read(part).unwrap(), b"theirs");

        let path = tmp.path().join(".photo-rate.pending");
        let pending = Pending::begin(&path, "transaction").unwrap();
        fs::remove_file(&path).unwrap();
        fs::write(&path, b"replacement").unwrap();
        assert!(pending.clear().is_err());
        assert_eq!(fs::read(&path).unwrap(), b"replacement");
    }
}
