//! 在目标目录独占暂存。只有写完并同步的文件才有发布接口。
use std::fs::{self, File, Metadata};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT: AtomicU64 = AtomicU64::new(0);

pub struct StagedFile {
    path: PathBuf,
    file: File,
}

pub struct ReadyFile {
    staging: StagedFile,
    snapshot: Metadata,
}

pub fn same_file(a: &Metadata, b: &Metadata) -> bool {
    if !a.is_file() || !b.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        a.dev() == b.dev() && a.ino() == b.ino()
    }
    #[cfg(not(unix))]
    {
        a.len() == b.len() && a.modified().ok() == b.modified().ok()
    }
}

impl StagedFile {
    pub fn create(dest: &Path) -> io::Result<Self> {
        Self::create_with(dest, |path| File::create_new(path))
    }

    /// create 仅在独占取得临时路径后才返回该文件的句柄。
    pub fn create_with(
        dest: &Path,
        mut create: impl FnMut(&Path) -> io::Result<File>,
    ) -> io::Result<Self> {
        loop {
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = dest.with_file_name(format!(".photo-{}-{n}.part", std::process::id()));
            if path == dest {
                continue;
            }
            match create(&path) {
                Ok(file) => return Ok(Self { path, file }),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
    }

    pub fn file(&mut self) -> &mut File {
        &mut self.file
    }

    pub fn finish(self) -> io::Result<ReadyFile> {
        self.file.sync_all()?;
        let snapshot = self.file.metadata()?;
        if snapshot.len() == 0 {
            return Err(io::Error::other("拒绝发布空文件"));
        }
        Ok(ReadyFile {
            staging: self,
            snapshot,
        })
    }
}

impl ReadyFile {
    pub fn verify(&self, path: &Path) -> io::Result<()> {
        let current = path.symlink_metadata()?;
        if !same_file(&self.snapshot, &current)
            || self.snapshot.len() != current.len()
            || self.snapshot.modified().ok() != current.modified().ok()
        {
            return Err(io::Error::other(format!(
                "文件已被修改或替换：{}",
                path.display()
            )));
        }
        Ok(())
    }

    /// link 是独占发布点。绝不退回可能覆盖或暴露部分内容的 rename / copy。
    pub fn publish(&self, dest: &Path) -> io::Result<()> {
        self.verify(&self.staging.path)?;
        fs::hard_link(&self.staging.path, dest)
    }
}

impl Drop for StagedFile {
    fn drop(&mut self) {
        let cleanup = || {
            if same_file(&self.file.metadata()?, &self.path.symlink_metadata()?) {
                fs::remove_file(&self.path)?;
            }
            Ok::<_, io::Error>(())
        };
        if let Err(e) = cleanup()
            && e.kind() != io::ErrorKind::NotFound
        {
            eprintln!("清理临时文件失败 {}：{e}", self.path.display());
        }
    }
}
