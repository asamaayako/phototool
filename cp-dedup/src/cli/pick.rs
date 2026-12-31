//! Pick 只处理脚本明确列出的路径，不从目录补入未通过判焦的其他 RAW。
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use tempfile::NamedTempFile;

use super::{existing_match, stage_copy};
use crate::photo_groups::{PhotoDir, publish_group, source_groups, supported};

const RECORD_HEADER: &[u8] = b"pick-v1\0";

// 记录完整来源名单，独立于 PASS 顺序。目标文件身份防止移走旧组后误用旧记录。
// 记录仅作整串比较，不从中读取路径来打开或改写任何文件。
fn origin(state: &Path, sources: &[PathBuf], targets: &[PathBuf]) -> Result<(PathBuf, Vec<u8>)> {
    let mut pairs: Vec<_> = sources.iter().zip(targets).collect();
    pairs.sort_by_key(|(_, dst)| *dst);
    let name = pairs[0].1.file_name().unwrap();
    let path = state.join(name).with_extension("src");
    let mut record = RECORD_HEADER.to_vec();
    for (src, dst) in pairs {
        record.extend_from_slice(src.canonicalize()?.as_os_str().as_encoded_bytes());
        record.push(0);
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let meta = dst.symlink_metadata()?;
            record.extend(meta.dev().to_le_bytes());
            record.extend(meta.ino().to_le_bytes());
        }
    }
    Ok((path, record))
}

fn reusable(state: &Path, sources: &[PathBuf], targets: &[PathBuf]) -> Result<bool> {
    let (path, expected) = origin(state, sources, targets)?;
    if !path
        .symlink_metadata()
        .is_ok_and(|m| m.is_file() && m.len() == expected.len() as u64)
        || fs::read(path)? != expected
    {
        return Ok(false);
    }
    for (src, dst) in sources.iter().zip(targets) {
        if existing_match(
            src,
            &src.symlink_metadata()?,
            dst,
            &dst.symlink_metadata()?,
            true,
        )?
        .is_none()
        {
            return Ok(false);
        }
    }
    Ok(true)
}

fn save_origin(state: &Path, sources: &[PathBuf], targets: &[PathBuf]) -> Result<()> {
    let (path, record) = origin(state, sources, targets)?;
    let mut tmp = NamedTempFile::new_in(state)?;
    tmp.write_all(&record)?;
    // Rate 移走照片后允许更新 Pick 自己的旧记录。其他文件和链接保持原样。
    match path.symlink_metadata() {
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            tmp.persist_noclobber(path)?;
        }
        Ok(meta) if meta.is_file() => {
            let mut header = [0; RECORD_HEADER.len()];
            fs::File::open(&path)?.read_exact(&mut header)?;
            if header != RECORD_HEADER {
                bail!("已有其他文件占用来源记录路径：{}", path.display());
            }
            tmp.persist(path)?;
        }
        Ok(_) => bail!("来源记录不是普通文件：{}", path.display()),
        Err(err) => return Err(err.into()),
    }
    Ok(())
}

fn copy_group(dir: &mut PhotoDir, state: &Path, sources: &[PathBuf], verbose: bool) -> Result<()> {
    for src in sources {
        let meta = src
            .symlink_metadata()
            .with_context(|| format!("读取源文件失败：{}", src.display()))?;
        if !supported(src) || !meta.is_file() {
            bail!("不是支持的 RAW/JPEG 普通文件：{}", src.display());
        }
    }
    loop {
        let (targets, reused) = dir.plan(sources, |paths| reusable(state, sources, paths))?;
        if !reused {
            // 所有成员都完整暂存后才开始发布。提前失败由 NamedTempFile 清理临时文件。
            let mut staged = sources
                .iter()
                .zip(&targets)
                .map(|(src, dst)| {
                    stage_copy(src, dst).with_context(|| format!("暂存失败：{}", src.display()))
                })
                .collect::<Result<Vec<_>>>()?
                .into_iter();
            if !publish_group(sources, &targets, |_, dst| {
                staged
                    .next()
                    .unwrap()
                    .persist_noclobber(dst)
                    .map(|_| ())
                    .map_err(|e| e.error)
            })? {
                continue;
            }
            save_origin(state, sources, &targets)
                .with_context(|| format!("已发布 {targets:?}，保存来源记录失败"))?;
        }
        let mut stdout = io::stdout().lock();
        for (src, dst) in sources.iter().zip(&targets) {
            if verbose {
                let detail = if reused {
                    "整组来源、成员和文件内容一致，跳过"
                } else {
                    "已复制"
                };
                eprintln!("{}: {detail} -> {}", src.display(), dst.display());
            }
            writeln!(stdout, "{}", dst.display()).context("写标准输出失败")?;
        }
        return Ok(());
    }
}

pub(super) fn run(paths: Vec<PathBuf>, dest: &Path, state: &Path, verbose: bool) -> Result<u8> {
    fs::create_dir_all(state)
        .with_context(|| format!("创建来源记录目录失败：{}", state.display()))?;
    if !state.symlink_metadata()?.is_dir() {
        bail!("来源记录目录必须是普通目录：{}", state.display());
    }
    let mut dir = PhotoDir::open(dest, false)?;
    let mut had_error = false;
    for sources in source_groups(paths) {
        if let Err(err) = copy_group(&mut dir, state, &sources, verbose) {
            eprintln!("cp-dedup: 来源组 {sources:?} 未完成：{err:#}");
            had_error = true;
        }
    }
    Ok(u8::from(had_error))
}
