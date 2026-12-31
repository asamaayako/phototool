//! cp-dedup：重名时默认快速去重，--verified 只复用字节完全相同的文件。
//!
//! 源路径来自标准输入（每行一个，边读边处理），标准输入为空时从参数读（最后一个参数是目标目录）。
//! stdout 输出每个源文件最终落在目标目录里的路径（一行一个），日志/错误走 stderr。

use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, IsTerminal, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use clap::Parser;
use tempfile::NamedTempFile;

mod pick;

#[derive(Parser, Debug)]
#[command(
    name = "cp-dedup",
    version,
    about = "复制文件，默认按大小和 mtime 快速去重，冲突则加序号保留两份",
    long_about = "把文件复制到已存在的目标目录，重名时去重，不覆盖已有文件。

管道模式从 stdin 每行读取一个源路径，忽略空行，默认边读边复制。参数只给目标目录。
stdin 是终端或为空时，最后一个参数是目标目录，前面是源文件。

默认快速模式在大小和 mtime 都相同时直接跳过，仅元数据匹配也可能漏掉不同内容。
大小相同但 mtime 不同时分块比较内容。导入原片建议用 --verified，只有字节完全一致才跳过。
大小不同或比较发现内容不同时依次尝试 name_1.ext、name_2.ext…，按同样规则检查。
复制保留源 mtime，先写隐藏临时文件再改名。
Pick 使用 --verified --photo-groups <来源记录目录>，收齐路径后按同目录、小写 stem 分组。
全组统一编号，来源、成员和字节全部一致才复用。

stdout 每行输出源文件最终在目标目录中的路径。日志和错误走 stderr。",
    after_help = "示例：\n  arw-focus /Volumes/CAMERA/DCIM | cp-dedup --verified ~/Pictures/picked\n  cp-dedup a.ARW b.ARW ~/Pictures/picked\n  cp-dedup -v a.ARW ~/Pictures/picked\n\n退出码：0 全部成功（含跳过）；1 有源文件处理失败或目标目录不可用；2 参数/用法错误。"
)]
pub struct Args {
    /// 源文件（可多个）+ 目标目录；从 stdin 读源路径时只写目标目录
    #[arg(value_name = "PATH")]
    pub paths: Vec<PathBuf>,

    /// 把复制/改名/跳过细节打印到 stderr
    #[arg(short, long)]
    pub verbose: bool,

    /// 对每个等长候选文件逐字节比较，即使 mtime 相同也要校验
    #[arg(long)]
    pub verified: bool,

    /// 收齐 RAW/JPEG 路径后整组编号，在指定目录保存来源记录（需 --verified）
    #[arg(long, requires = "verified", value_name = "DIR")]
    pub photo_groups: Option<PathBuf>,
}

fn numbered_file_name(path: &Path, idx: u32) -> Result<OsString> {
    let mut name = path.file_stem().context("源文件没有文件名")?.to_os_string();
    name.push(format!("_{idx}"));
    if let Some(ext) = path.extension() {
        name.push(".");
        name.push(ext);
    }
    Ok(name)
}

fn stage_copy(src: &Path, dst: &Path) -> Result<NamedTempFile> {
    let mut input = File::open(src)?;
    let metadata = input.metadata()?;
    let mut tmp = NamedTempFile::new_in(dst.parent().context("目标路径没有目录")?)?;
    let copied = io::copy(&mut input, &mut tmp)
        .with_context(|| format!("复制失败：{} -> {}", src.display(), dst.display()))?;
    if copied != metadata.len() {
        bail!("复制期间源文件大小发生变化：{}", src.display());
    }
    tmp.as_file().set_modified(metadata.modified()?)?;
    tmp.as_file().set_permissions(metadata.permissions())?;
    Ok(tmp)
}

/// If a concurrent writer won the name, retain the staged file for the next candidate.
fn publish_atomic(tmp: NamedTempFile, dst: &Path) -> Result<Option<NamedTempFile>> {
    match tmp.persist_noclobber(dst) {
        Ok(_) => Ok(None),
        Err(e) if e.error.kind() == io::ErrorKind::AlreadyExists => Ok(Some(e.file)),
        Err(e) => Err(e).with_context(|| format!("改名失败：{}", dst.display())),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopyOutcome {
    Copied,
    Skipped,
}

fn same_contents(src: &Path, cand: &Path) -> io::Result<bool> {
    const BUFFER_SIZE: usize = 64 * 1024;
    let mut source = BufReader::with_capacity(BUFFER_SIZE, File::open(src)?);
    let mut candidate = BufReader::with_capacity(BUFFER_SIZE, File::open(cand)?);
    loop {
        let left = source.fill_buf()?;
        let right = candidate.fill_buf()?;
        // 两边单次读取的长度可能不同，只消耗已比较的部分。
        let n = left.len().min(right.len());
        if n == 0 {
            return Ok(left.is_empty() && right.is_empty());
        }
        if left[..n] != right[..n] {
            return Ok(false);
        }
        source.consume(n);
        candidate.consume(n);
    }
}

enum MatchKind {
    Metadata,
    Content,
}

fn existing_match(
    src: &Path,
    src_meta: &fs::Metadata,
    cand: &Path,
    dst_meta: &fs::Metadata,
    verify_content: bool,
) -> Result<Option<MatchKind>> {
    if !dst_meta.is_file() || src_meta.len() != dst_meta.len() {
        return Ok(None);
    }
    if !verify_content {
        let src_mtime = src_meta.modified().context("读取源文件修改时间失败")?;
        let dst_mtime = dst_meta
            .modified()
            .with_context(|| format!("读取修改时间失败：{}", cand.display()))?;
        if src_mtime == dst_mtime {
            return Ok(Some(MatchKind::Metadata));
        }
    }
    same_contents(src, cand)
        .map(|same| same.then_some(MatchKind::Content))
        .with_context(|| format!("比较文件内容失败：{} 和 {}", src.display(), cand.display()))
}

/// 同名文件大小和 mtime 都相同就直接跳过，大小相同但 mtime 不同时比较内容。
/// 冲突时保留目标文件，按相同规则依次检查 `_1`、`_2` 等候选文件。
pub fn copy_dedup(src: &Path, dest_dir: &Path, verbose: bool) -> Result<(PathBuf, CopyOutcome)> {
    dedup(src, src, dest_dir, verbose, None, false)
}

/// 与 [`copy_dedup`] 使用相同的命名规则，即使 mtime 相同也只复用字节完全一致的文件。
pub fn copy_dedup_verified(
    src: &Path,
    dest_dir: &Path,
    verbose: bool,
) -> Result<(PathBuf, CopyOutcome)> {
    dedup(src, src, dest_dir, verbose, None, true)
}

/// Publish a completed temporary file in its own directory using the desired
/// basename and the same collision rules as [`copy_dedup_verified`]. Consumes the staging
/// file on success, skip and error.
pub fn publish_staged(file: NamedTempFile, name: &Path) -> Result<(PathBuf, CopyOutcome)> {
    let src = file.path().to_owned();
    let dir = src.parent().context("Missing staging directory")?;
    dedup(&src, name, dir, false, Some(file), true)
}

fn dedup(
    src: &Path,
    name: &Path,
    dest_dir: &Path,
    verbose: bool,
    mut staged: Option<NamedTempFile>,
    verify_content: bool,
) -> Result<(PathBuf, CopyOutcome)> {
    let file_name = name.file_name().context("源路径没有文件名")?;
    let src_meta =
        fs::metadata(src).with_context(|| format!("读取元数据失败：{}", src.display()))?;
    if !src_meta.is_file() {
        bail!("不是普通文件：{}", src.display());
    }

    for idx in 0..=u32::MAX {
        let cand = if idx == 0 {
            dest_dir.join(file_name)
        } else {
            dest_dir.join(numbered_file_name(name, idx)?)
        };
        // A link (even a dangling or looping one) occupies its own name.
        let dst_meta = match fs::symlink_metadata(&cand) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                let tmp = match staged.take() {
                    Some(file) => file,
                    None => stage_copy(src, &cand)?,
                };
                staged = publish_atomic(tmp, &cand)?;
                if staged.is_none() {
                    if verbose {
                        let message = if idx == 0 {
                            "已复制"
                        } else {
                            "同名文件不一致，加序号复制"
                        };
                        eprintln!("{}: {message} -> {}", src.display(), cand.display());
                    }
                    return Ok((cand, CopyOutcome::Copied));
                }
                // Check a concurrent winner against our source, too.
                match fs::symlink_metadata(&cand) {
                    Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                    result => result?,
                }
            }
            result => result.with_context(|| format!("读取元数据失败：{}", cand.display()))?,
        };
        if let Some(kind) = existing_match(src, &src_meta, &cand, &dst_meta, verify_content)? {
            if verbose {
                let reason = match kind {
                    MatchKind::Metadata => "仅元数据匹配，未校验内容",
                    MatchKind::Content => "文件内容一致",
                };
                eprintln!("{}: {reason}，跳过：{}", src.display(), cand.display());
            }
            return Ok((cand, CopyOutcome::Skipped));
        }
    }
    bail!("没有可用的文件名：{}", src.display())
}

fn handle_source(src: &Path, dest_dir: &Path, args: &Args, had_error: &mut bool) {
    let copy = if args.verified {
        copy_dedup_verified
    } else {
        copy_dedup
    };
    match copy(src, dest_dir, args.verbose) {
        Ok((dest, _)) => {
            let mut out = io::stdout().lock();
            if let Err(e) = writeln!(out, "{}", dest.display()).and_then(|_| out.flush()) {
                eprintln!("cp-dedup: 写标准输出失败：{e}");
                *had_error = true;
            }
        }
        Err(e) => {
            eprintln!("cp-dedup: {}: {e:#}", src.display());
            *had_error = true;
        }
    }
}

pub fn run(args: Args) -> Result<u8> {
    let stdin = io::stdin();
    let is_terminal = stdin.is_terminal();
    let mut stdin_lock = stdin.lock();
    let mut first_line: Option<String> = None;

    // stdin 不是终端时，先拿第一条非空路径，判断是管道模式还是空输入回退参数模式。
    if !is_terminal {
        loop {
            let mut line = String::new();
            if stdin_lock
                .read_line(&mut line)
                .context("读取标准输入失败")?
                == 0
            {
                break;
            }
            let line = line.strip_suffix('\n').unwrap_or(&line);
            let line = line.strip_suffix('\r').unwrap_or(line);
            if line.is_empty() {
                continue;
            }
            first_line = Some(line.to_owned());
            break;
        }
    }

    let dest_dir = if first_line.is_none() {
        if args.paths.len() < 2 {
            bail!(
                "用法：cp-dedup [选项] <源文件>... <目标目录>，或从 stdin 读源路径后接 <目标目录>"
            );
        }
        args.paths.last().expect("已检查至少 2 个参数").clone()
    } else if args.paths.len() == 1 {
        args.paths[0].clone()
    } else {
        bail!(
            "标准输入有源路径时，只需要再给一个目标目录（当前给了 {} 个参数）",
            args.paths.len()
        );
    };

    let is_dir = fs::metadata(&dest_dir).map(|m| m.is_dir()).unwrap_or(false);
    if !is_dir {
        eprintln!("cp-dedup: 目标目录不存在或不是目录：{}", dest_dir.display());
        return Ok(1);
    }

    let mut had_error = false;
    let mut sources = Vec::new();
    let mut handle = |src: &Path| {
        if args.photo_groups.is_some() {
            sources.push(src.to_owned());
        } else {
            handle_source(src, &dest_dir, &args, &mut had_error);
        }
    };
    if let Some(first) = first_line {
        handle(Path::new(&first));
        for line in stdin_lock.lines() {
            let line = line.context("读取标准输入失败")?;
            let line = line.strip_suffix('\r').unwrap_or(&line);
            if !line.is_empty() {
                handle(Path::new(line));
            }
        }
    } else {
        for src in &args.paths[..args.paths.len() - 1] {
            handle(src);
        }
    }
    if let Some(state) = &args.photo_groups {
        return pick::run(sources, &dest_dir, state, args.verbose);
    }
    Ok(if had_error { 1 } else { 0 })
}

#[cfg(test)]
mod tests {
    use std::fs::FileTimes;
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::*;

    fn scratch_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "cp-dedup-test-{tag}-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn set_mtime(path: &Path, secs: u64) {
        let t = UNIX_EPOCH + std::time::Duration::from_secs(secs);
        File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_times(FileTimes::new().set_modified(t))
            .unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn existing_files_and_dangling_links_are_never_replaced() {
        let root = tempfile::tempdir().unwrap();
        let dest = root.path().join("dest");
        fs::create_dir(&dest).unwrap();
        let src = root.path().join("photo.jpg");
        fs::write(&src, b"new").unwrap();
        fs::write(dest.join("photo_1.jpg"), b"keep").unwrap();
        let occupied = dest.join("photo_1.jpg");
        let tmp = stage_copy(&src, &occupied).unwrap();
        assert!(publish_atomic(tmp, &occupied).unwrap().is_some());
        std::os::unix::fs::symlink("missing", dest.join("photo.jpg")).unwrap();
        let (path, outcome) = copy_dedup(&src, &dest, false).unwrap();
        assert_eq!(outcome, CopyOutcome::Copied);
        assert_eq!(path, dest.join("photo_2.jpg"));
        assert!(dest.join("photo.jpg").is_symlink());
        assert_eq!(fs::read(dest.join("photo_1.jpg")).unwrap(), b"keep");
        assert_eq!(fs::read_dir(&dest).unwrap().count(), 3);
    }

    #[cfg(unix)]
    #[test]
    fn live_symlink_to_source_is_preserved_and_an_independent_copy_is_created() {
        let root = tempfile::tempdir().unwrap();
        let dest = root.path().join("dest");
        fs::create_dir(&dest).unwrap();
        let src = root.path().join("photo.jpg");
        fs::write(&src, b"photo").unwrap();
        let link = dest.join("photo.jpg");
        std::os::unix::fs::symlink(&src, &link).unwrap();
        let (path, outcome) = copy_dedup(&src, &dest, false).unwrap();
        assert_eq!(outcome, CopyOutcome::Copied);
        assert_eq!(path, dest.join("photo_1.jpg"));
        assert_eq!(fs::read_link(link).unwrap(), src);
        fs::remove_file(src).unwrap();
        assert_eq!(fs::read(path).unwrap(), b"photo");
    }

    #[cfg(unix)]
    #[test]
    fn numbered_symlink_is_skipped_on_copy_and_on_reuse() {
        let root = tempfile::tempdir().unwrap();
        let dest = root.path().join("dest");
        fs::create_dir(&dest).unwrap();
        let src = root.path().join("photo.jpg");
        fs::write(&src, b"photo").unwrap();
        fs::write(dest.join("photo.jpg"), b"keep").unwrap();
        let link = dest.join("photo_1.jpg");
        std::os::unix::fs::symlink(&src, &link).unwrap();
        for outcome in [CopyOutcome::Copied, CopyOutcome::Skipped] {
            assert_eq!(
                copy_dedup(&src, &dest, false).unwrap(),
                (dest.join("photo_2.jpg"), outcome)
            );
            assert_eq!(fs::read_link(&link).unwrap(), src);
        }
    }

    #[test]
    fn identical_bytes_with_different_mtimes_reuse_the_original() {
        let root = tempfile::tempdir().unwrap();
        let dest = root.path().join("dest");
        fs::create_dir(&dest).unwrap();
        let src = root.path().join("photo.jpg");
        fs::write(&src, b"same JPEG").unwrap();
        set_mtime(&src, 1_000);
        let (original, _) = copy_dedup(&src, &dest, false).unwrap();
        let mtime = fs::metadata(&original).unwrap().modified().unwrap();

        set_mtime(&src, 2_000);
        assert_eq!(
            copy_dedup(&src, &dest, false).unwrap(),
            (original.clone(), CopyOutcome::Skipped)
        );
        assert_eq!(fs::metadata(original).unwrap().modified().unwrap(), mtime);
        assert_eq!(fs::read_dir(dest).unwrap().count(), 1);
    }

    #[test]
    fn different_last_byte_gets_a_suffix_reused_after_an_mtime_change() {
        let root = tempfile::tempdir().unwrap();
        let dest = root.path().join("dest");
        fs::create_dir(&dest).unwrap();
        let src = root.path().join("photo.jpg");
        let original = dest.join("photo.jpg");
        let numbered = dest.join("photo_1.jpg");
        let mut bytes = vec![0; 128 * 1024 + 1];
        fs::write(&original, &bytes).unwrap();
        set_mtime(&original, 1_000);
        *bytes.last_mut().unwrap() = 1;
        fs::write(&src, &bytes).unwrap();
        set_mtime(&src, 2_000);

        assert_eq!(
            copy_dedup(&src, &dest, false).unwrap(),
            (numbered.clone(), CopyOutcome::Copied)
        );
        set_mtime(&src, 3_000);
        assert_eq!(
            copy_dedup(&src, &dest, false).unwrap(),
            (numbered.clone(), CopyOutcome::Skipped)
        );
        assert_eq!(fs::read(numbered).unwrap(), bytes);
        assert_eq!(fs::read(original).unwrap(), vec![0; bytes.len()]);
        assert_eq!(fs::read_dir(dest).unwrap().count(), 2);
    }

    #[test]
    fn copy_dedup_uses_rsync_quick_check() {
        let root = scratch_dir("copy");
        let src_dir = root.join("src");
        let dst_dir = root.join("dst");
        fs::create_dir_all(&src_dir).unwrap();
        fs::create_dir_all(&dst_dir).unwrap();
        let src = src_dir.join("DSC00001.ARW");

        fs::write(&src, b"version-A").unwrap();
        set_mtime(&src, 1_000);
        let (p1, o1) = copy_dedup(&src, &dst_dir, false).unwrap();
        assert_eq!(o1, CopyOutcome::Copied);
        assert_eq!(p1, dst_dir.join("DSC00001.ARW"));
        assert_eq!(fs::read(&p1).unwrap(), b"version-A");
        assert_eq!(
            fs::metadata(&p1).unwrap().modified().unwrap(),
            fs::metadata(&src).unwrap().modified().unwrap()
        );

        // 同名、大小/mtime 相同：按 rsync 快速检查直接跳过。
        let (p2, o2) = copy_dedup(&src, &dst_dir, false).unwrap();
        assert_eq!(o2, CopyOutcome::Skipped);
        assert_eq!(p2, p1);

        // 同名、大小和 mtime 相同但内容不同：rsync 默认也不会发现，跳过且不覆盖。
        fs::write(&src, b"version-B").unwrap();
        set_mtime(&src, 1_000);
        let (p3, o3) = copy_dedup(&src, &dst_dir, false).unwrap();
        assert_eq!(o3, CopyOutcome::Skipped);
        assert_eq!(p3, p1);
        assert_eq!(fs::read(&p1).unwrap(), b"version-A");

        // 大小相同，但 mtime 和内容都不同，加序号另存。
        set_mtime(&src, 2_000);
        let (p4, o4) = copy_dedup(&src, &dst_dir, false).unwrap();
        assert_eq!(o4, CopyOutcome::Copied);
        assert_eq!(p4, dst_dir.join("DSC00001_1.ARW"));
        assert_eq!(fs::read(&p4).unwrap(), b"version-B");
        assert_eq!(
            fs::metadata(&p4).unwrap().modified().unwrap(),
            fs::metadata(&src).unwrap().modified().unwrap()
        );

        // 已有序号的候选文件同样按大小/mtime 比较，一致就跳过。
        let (p5, o5) = copy_dedup(&src, &dst_dir, false).unwrap();
        assert_eq!(o5, CopyOutcome::Skipped);
        assert_eq!(p5, p4);

        // 内容长度变化：继续找下一个序号。
        fs::write(&src, b"version-CC").unwrap();
        set_mtime(&src, 2_000);
        let (p6, o6) = copy_dedup(&src, &dst_dir, false).unwrap();
        assert_eq!(o6, CopyOutcome::Copied);
        assert_eq!(p6, dst_dir.join("DSC00001_2.ARW"));
        assert_eq!(fs::read(&p6).unwrap(), b"version-CC");

        // 再跑一次：命中 _2，跳过。
        let (p7, o7) = copy_dedup(&src, &dst_dir, false).unwrap();
        assert_eq!(o7, CopyOutcome::Skipped);
        assert_eq!(p7, p6);

        let _ = fs::remove_dir_all(&root);
    }
}
