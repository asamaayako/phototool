//! cp-dedup：把源文件复制到目标目录，重名时按内容去重。
//!
//! 源路径来自标准输入（每行一个），标准输入为空时从参数读（最后一个参数是目标目录）。
//! stdout 输出每个源文件最终落在目标目录里的路径（一行一个），日志/错误走 stderr。

use std::ffi::OsString;
use std::fs::{self, File, FileTimes};
use std::io::{self, BufRead, IsTerminal, Read};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, Result, bail};
use clap::Parser;
use sha2::{Digest, Sha256};

#[derive(Parser, Debug)]
#[command(
    name = "cp-dedup",
    version,
    about = "把文件复制到目标目录；同名文件按大小、mtime、SHA-256 去重，冲突则加序号保留两份",
    long_about = "把文件复制到目标目录，重名时按内容去重。\n\n输入方式：\n  - 管道模式：stdin 每行一个源文件路径（空行忽略），参数只给一个已存在的目标目录；\n  - 参数模式：stdin 是终端或为空时，最后一个参数是目标目录，前面是源文件。\n\n去重规则：目标同名文件与源的大小、mtime、SHA-256 全同则跳过；否则保留原文件，新文件改名为 name_1.ext、name_2.ext… 另存（带序号的候选文件也按同样规则比较）。目标目录必须已存在；复制保留源 mtime，先写隐藏临时文件再改名。\n\nstdout 每行输出源文件最终在目标目录中的路径；日志和错误走 stderr。",
    after_help = "示例：\n  arw-focus /Volumes/CAMERA/DCIM | cp-dedup ~/Pictures/picked\n  cp-dedup a.ARW b.ARW ~/Pictures/picked\n  cp-dedup -v a.ARW ~/Pictures/picked\n\n退出码：0 全部成功（含跳过）；1 有源文件处理失败或目标目录不可用；2 参数/用法错误。"
)]
struct Args {
    /// 源文件（可多个）+ 目标目录；从 stdin 读源路径时只写目标目录
    #[arg(value_name = "PATH")]
    paths: Vec<PathBuf>,

    /// 把复制/改名/跳过细节打印到 stderr
    #[arg(short, long)]
    verbose: bool,
}

fn main() -> ExitCode {
    let args = Args::parse();
    match run(args) {
        Ok(code) => ExitCode::from(code),
        Err(e) => {
            eprintln!("cp-dedup: {e:#}");
            ExitCode::from(2)
        }
    }
}

/// 读 stdin 的路径列表。stdin 是终端或读到空数据时返回 None。
fn stdin_paths() -> Result<Option<Vec<PathBuf>>> {
    let stdin = io::stdin();
    if stdin.is_terminal() {
        return Ok(None);
    }
    let mut paths = Vec::new();
    for line in stdin.lock().lines() {
        let line = line.context("读取标准输入失败")?;
        let line = line.strip_suffix('\r').unwrap_or(&line);
        if line.is_empty() {
            continue;
        }
        paths.push(PathBuf::from(line));
    }
    if paths.is_empty() {
        Ok(None)
    } else {
        Ok(Some(paths))
    }
}

/// 决定源列表和目标目录：
/// - stdin 有数据：参数只能是一个目标目录，源来自 stdin
/// - stdin 为空：同 cp，最后一个参数是目标目录，前面是源
fn resolve_paths(args: &Args) -> Result<(Vec<PathBuf>, PathBuf)> {
    if let Some(sources) = stdin_paths()? {
        if args.paths.len() != 1 {
            bail!(
                "标准输入有源路径时，只需要再给一个目标目录（当前给了 {} 个参数）",
                args.paths.len()
            );
        }
        return Ok((sources, args.paths[0].clone()));
    }
    if args.paths.len() < 2 {
        bail!("用法：cp-dedup [选项] <源文件>... <目标目录>，或从 stdin 读源路径后接 <目标目录>");
    }
    let dest = args.paths.last().expect("已检查至少 2 个参数").clone();
    let sources = args.paths[..args.paths.len() - 1].to_vec();
    Ok((sources, dest))
}

fn hash_file(path: &Path) -> Result<[u8; 32]> {
    let mut f = File::open(path).with_context(|| format!("打开失败：{}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1024 * 1024];
    loop {
        let n = f
            .read(&mut buf)
            .with_context(|| format!("读取失败：{}", path.display()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let digest = hasher.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    Ok(out)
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

fn copy_atomic(src: &Path, dst: &Path) -> Result<()> {
    let modified = fs::metadata(src)
        .with_context(|| format!("读取元数据失败：{}", src.display()))?
        .modified()
        .context("源文件没有修改时间")?;
    let mut tmp_name = OsString::from(".");
    tmp_name.push(dst.file_name().context("目标路径没有文件名")?);
    tmp_name.push(format!(".{}.tmp", std::process::id()));
    let tmp = dst.with_file_name(tmp_name);
    let _ = fs::remove_file(&tmp);
    if let Err(e) = fs::copy(src, &tmp) {
        let _ = fs::remove_file(&tmp);
        return Err(e).with_context(|| format!("复制失败：{} -> {}", src.display(), dst.display()));
    }
    let set_time = File::options()
        .write(true)
        .open(&tmp)
        .and_then(|f| f.set_times(FileTimes::new().set_modified(modified)));
    if let Err(e) = set_time {
        let _ = fs::remove_file(&tmp);
        return Err(e).with_context(|| format!("保留修改时间失败：{}", dst.display()));
    }
    if let Err(e) = fs::rename(&tmp, dst) {
        let _ = fs::remove_file(&tmp);
        return Err(e).with_context(|| format!("改名失败：{} -> {}", tmp.display(), dst.display()));
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CopyOutcome {
    Copied,
    Skipped,
}

/// 判断源文件和已存在的候选是否一致：大小、mtime、SHA-256 三项全同才算一致。
/// 大小不同或 mtime 不同直接判定不一致，不必立刻读内容；只有前两项相同才计算 hash。
fn existing_matches(
    src: &Path,
    src_meta: &fs::Metadata,
    cand: &Path,
    src_hash: &mut Option<[u8; 32]>,
) -> Result<bool> {
    let dst_meta =
        fs::metadata(cand).with_context(|| format!("读取元数据失败：{}", cand.display()))?;
    if !dst_meta.is_file() {
        return Ok(false);
    }
    if src_meta.len() != dst_meta.len() {
        return Ok(false);
    }
    let src_mtime = src_meta.modified().context("读取源文件修改时间失败")?;
    let dst_mtime = dst_meta
        .modified()
        .with_context(|| format!("读取修改时间失败：{}", cand.display()))?;
    if src_mtime != dst_mtime {
        return Ok(false);
    }
    let src_hash = match *src_hash {
        Some(h) => h,
        None => {
            let h = hash_file(src)?;
            *src_hash = Some(h);
            h
        }
    };
    Ok(src_hash == hash_file(cand)?)
}

/// 带去重的复制：目标同名不存在直接复制；已存在则比较大小、mtime、SHA-256，
/// 三项全同跳过，否则保留目标文件并按 `_1`、`_2`… 加序号另存（已有序号的也按三项比较）。
fn copy_dedup(src: &Path, dest_dir: &Path, verbose: bool) -> Result<(PathBuf, CopyOutcome)> {
    let file_name = src.file_name().context("源路径没有文件名")?;
    let first = dest_dir.join(file_name);
    let src_meta =
        fs::metadata(src).with_context(|| format!("读取元数据失败：{}", src.display()))?;
    if !src_meta.is_file() {
        bail!("不是普通文件：{}", src.display());
    }

    if !first.exists() {
        copy_atomic(src, &first)?;
        if verbose {
            eprintln!("{}: 已复制 -> {}", src.display(), first.display());
        }
        return Ok((first, CopyOutcome::Copied));
    }

    let mut src_hash: Option<[u8; 32]> = None;
    if existing_matches(src, &src_meta, &first, &mut src_hash)? {
        if verbose {
            eprintln!(
                "{}: 已存在一致文件（大小、mtime、SHA-256），跳过：{}",
                src.display(),
                first.display()
            );
        }
        return Ok((first, CopyOutcome::Skipped));
    }

    let mut idx: u32 = 1;
    loop {
        let cand = dest_dir.join(numbered_file_name(src, idx)?);
        if !cand.exists() {
            copy_atomic(src, &cand)?;
            if verbose {
                eprintln!(
                    "{}: 同名文件不一致，加序号复制 -> {}",
                    src.display(),
                    cand.display()
                );
            }
            return Ok((cand, CopyOutcome::Copied));
        }
        if existing_matches(src, &src_meta, &cand, &mut src_hash)? {
            if verbose {
                eprintln!(
                    "{}: 已存在一致文件（大小、mtime、SHA-256），跳过：{}",
                    src.display(),
                    cand.display()
                );
            }
            return Ok((cand, CopyOutcome::Skipped));
        }
        idx += 1;
    }
}

fn run(args: Args) -> Result<u8> {
    let (sources, dest_dir) = resolve_paths(&args)?;
    let is_dir = fs::metadata(&dest_dir).map(|m| m.is_dir()).unwrap_or(false);
    if !is_dir {
        eprintln!("cp-dedup: 目标目录不存在或不是目录：{}", dest_dir.display());
        return Ok(1);
    }

    let mut had_error = false;
    for src in sources {
        match copy_dedup(&src, &dest_dir, args.verbose) {
            Ok((dest, _)) => println!("{}", dest.display()),
            Err(e) => {
                eprintln!("cp-dedup: {}: {e:#}", src.display());
                had_error = true;
            }
        }
    }

    Ok(if had_error { 1 } else { 0 })
}

#[cfg(test)]
mod tests {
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

    #[test]
    fn copy_dedup_compares_size_mtime_and_hash() {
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

        // 同名、大小/mtime/hash 全同：跳过
        let (p2, o2) = copy_dedup(&src, &dst_dir, false).unwrap();
        assert_eq!(o2, CopyOutcome::Skipped);
        assert_eq!(p2, p1);

        // 同名、大小和 mtime 相同但内容不同：加序号另存，原文件不动
        fs::write(&src, b"version-B").unwrap();
        set_mtime(&src, 1_000);
        let (p3, o3) = copy_dedup(&src, &dst_dir, false).unwrap();
        assert_eq!(o3, CopyOutcome::Copied);
        assert_ne!(p3, p1);
        assert_eq!(p3, dst_dir.join("DSC00001_1.ARW"));
        assert_eq!(fs::read(&p1).unwrap(), b"version-A");
        assert_eq!(fs::read(&p3).unwrap(), b"version-B");

        // 再换内容：继续加序号
        fs::write(&src, b"version-C").unwrap();
        set_mtime(&src, 1_000);
        let (p4, o4) = copy_dedup(&src, &dst_dir, false).unwrap();
        assert_eq!(o4, CopyOutcome::Copied);
        assert_eq!(p4, dst_dir.join("DSC00001_2.ARW"));
        assert_eq!(fs::read(&p4).unwrap(), b"version-C");

        // 原内容一样但 mtime 不同：也算不一致，留两份
        fs::write(&src, b"version-A").unwrap();
        set_mtime(&src, 2_000);
        let (p5, o5) = copy_dedup(&src, &dst_dir, false).unwrap();
        assert_eq!(o5, CopyOutcome::Copied);
        assert_ne!(p5, p1);
        assert_eq!(p5, dst_dir.join("DSC00001_3.ARW"));
        assert_eq!(fs::read(&p5).unwrap(), b"version-A");
        assert_eq!(
            fs::metadata(&p5).unwrap().modified().unwrap(),
            fs::metadata(&src).unwrap().modified().unwrap()
        );

        // 再跑一次全部一致：跳过
        let (p6, o6) = copy_dedup(&src, &dst_dir, false).unwrap();
        assert_eq!(o6, CopyOutcome::Skipped);
        assert_eq!(p6, p5);

        let _ = fs::remove_dir_all(&root);
    }
}
