use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use cp_dedup::{CopyOutcome, copy_dedup, copy_dedup_verified, publish_staged};

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root =
            std::env::temp_dir().join(format!("cp-dedup-{tag}-{}-{nanos}", std::process::id()));
        fs::create_dir(&root).unwrap();
        Self(root)
    }

    fn dir(&self, name: &str) -> PathBuf {
        let path = self.0.join(name);
        fs::create_dir_all(&path).unwrap();
        path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

// 固定修改时间，单独测试大小变化，不依赖文件系统的时间精度。
fn write_file(path: &Path, bytes: &[u8]) {
    let mut file = File::create(path).unwrap();
    file.write_all(bytes).unwrap();
    file.set_modified(UNIX_EPOCH + Duration::from_secs(1_700_000_000))
        .unwrap();
}

fn cli() -> Command {
    Command::new(env!("CARGO_BIN_EXE_cp-dedup"))
}

fn assert_paths(output: Output, expected: &[&Path]) {
    assert!(output.status.success(), "{output:?}");
    let lines: String = expected
        .iter()
        .map(|path| format!("{}\n", path.display()))
        .collect();
    assert_eq!(String::from_utf8(output.stdout).unwrap(), lines);
}

#[test]
fn copies_nested_file_directly_into_existing_destination() {
    let tmp = TempDir::new("unique");
    let src = tmp.dir("card/DCIM/100").join("photo.ARW");
    let dest = tmp.dir("archive/2026/picked");
    let copied = dest.join("photo.ARW");
    write_file(&src, b"original");

    let output = cli().arg(&src).arg(&dest).output().unwrap();
    assert_paths(output, &[&copied]);
    assert_eq!(fs::read(&copied).unwrap(), b"original");
    assert_eq!(
        fs::metadata(&copied).unwrap().modified().unwrap(),
        fs::metadata(&src).unwrap().modified().unwrap()
    );
    assert_eq!(fs::read_dir(&dest).unwrap().count(), 1);
}

#[test]
fn cli_defaults_to_fast_reuse_on_matching_size_and_mtime() {
    let tmp = TempDir::new("skip");
    let src = tmp.dir("src").join("photo.ARW");
    let dest = tmp.dir("dest");
    let existing = dest.join("photo.ARW");
    write_file(&src, b"new");
    write_file(&existing, b"old");

    let output = cli().arg("-v").arg(&src).arg(&dest).output().unwrap();
    assert!(String::from_utf8_lossy(&output.stderr).contains("仅元数据匹配"));
    assert_paths(output, &[&existing]);
    assert_eq!(fs::read(&existing).unwrap(), b"old");
    assert_eq!(fs::read_dir(&dest).unwrap().count(), 1);
}

#[test]
fn verified_cli_only_reuses_identical_bytes_even_for_numbered_files() {
    let tmp = TempDir::new("verified-cli");
    let src = tmp.dir("card A").join("photo.ARW");
    let dest = tmp.dir("dest");
    let existing = dest.join("photo.ARW");
    let numbered = dest.join("photo_1.ARW");
    write_file(&existing, b"aa");
    write_file(&src, b"bb");

    for _ in 0..2 {
        let output = cli()
            .arg("--verified")
            .arg(&src)
            .arg(&dest)
            .output()
            .unwrap();
        assert_paths(output, &[&numbered]);
        assert_eq!(fs::read(&existing).unwrap(), b"aa");
        assert_eq!(fs::read(&numbered).unwrap(), b"bb");
        assert_eq!(fs::read_dir(&dest).unwrap().count(), 2);
    }

    write_file(&src, b"cc");
    let output = cli()
        .arg("--verified")
        .arg(&src)
        .arg(&dest)
        .output()
        .unwrap();
    let next = dest.join("photo_2.ARW");
    assert_paths(output, &[&next]);
    assert_eq!(fs::read(numbered).unwrap(), b"bb");
    assert_eq!(fs::read(next).unwrap(), b"cc");
}

#[test]
fn only_fast_copy_reuses_different_bytes_with_matching_size_and_mtime() {
    let tmp = TempDir::new("verified");
    let src = tmp.dir("src").join("photo.ARW");
    let dest = tmp.dir("dest");
    let existing = dest.join("photo.ARW");
    let numbered = dest.join("photo_1.ARW");
    write_file(&src, b"new");
    write_file(&existing, b"old");

    assert_eq!(
        copy_dedup(&src, &dest, false).unwrap(),
        (existing.clone(), CopyOutcome::Skipped)
    );
    for outcome in [CopyOutcome::Copied, CopyOutcome::Skipped] {
        assert_eq!(
            copy_dedup_verified(&src, &dest, false).unwrap(),
            (numbered.clone(), outcome)
        );
    }
    assert_eq!(fs::read(existing).unwrap(), b"old");
    assert_eq!(fs::read(numbered).unwrap(), b"new");
    assert_eq!(fs::read_dir(dest).unwrap().count(), 2);
}

#[test]
fn staged_publish_preserves_different_bytes_with_matching_size_and_mtime() {
    let tmp = TempDir::new("staged");
    let dest = tmp.dir("dest");
    let existing = dest.join("photo.jpg");
    let numbered = dest.join("photo_1.jpg");
    write_file(&existing, b"old");

    for outcome in [CopyOutcome::Copied, CopyOutcome::Skipped] {
        let staged = tempfile::NamedTempFile::new_in(&dest).unwrap();
        write_file(staged.path(), b"new");
        assert_eq!(
            publish_staged(staged, Path::new("photo.jpg")).unwrap(),
            (numbered.clone(), outcome)
        );
        assert_eq!(fs::read(&existing).unwrap(), b"old");
        assert_eq!(fs::read(&numbered).unwrap(), b"new");
        assert_eq!(fs::read_dir(&dest).unwrap().count(), 2);
    }
}

#[test]
fn repeated_stdin_runs_preserve_original_and_reuse_numbered_copies() {
    let tmp = TempDir::new("collisions");
    let first = tmp.dir("card A").join("photo.ARW");
    let second = tmp.dir("card B").join("photo.ARW");
    let dest = tmp.dir("dest");
    let original = dest.join("photo.ARW");
    let one = dest.join("photo_1.ARW");
    let two = dest.join("photo_2.ARW");
    write_file(&original, b"old");
    write_file(&first, b"first");
    write_file(&second, b"second");
    let list = tmp.0.join("sources.txt");
    fs::write(
        &list,
        format!("\n{}\n{}\n", first.display(), second.display()),
    )
    .unwrap();

    for _ in 0..2 {
        let output = cli()
            .arg(&dest)
            .stdin(File::open(&list).unwrap())
            .output()
            .unwrap();
        assert_paths(output, &[&one, &two]);
        assert_eq!(fs::read(&original).unwrap(), b"old");
        assert_eq!(fs::read(&one).unwrap(), b"first");
        assert_eq!(fs::read(&two).unwrap(), b"second");
        assert_eq!(fs::read_dir(&dest).unwrap().count(), 3);
    }
}

#[test]
fn directory_source_is_rejected_without_recursing() {
    let tmp = TempDir::new("directory");
    let src = tmp.dir("card");
    let dest = tmp.dir("dest");
    write_file(&tmp.dir("card/DCIM").join("photo.ARW"), b"photo");

    let output = cli().arg(src).arg(&dest).output().unwrap();
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(output.stdout.is_empty());
    assert_eq!(fs::read_dir(&dest).unwrap().count(), 0);
}
