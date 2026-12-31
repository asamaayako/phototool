//! Exercise the unpacked launchers with a real cp-dedup and no GUI or camera.
#![cfg(unix)]

use std::fs;
use std::io::Write;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;
use std::process::{Command, Output};

use tempfile::{TempDir, tempdir};

fn package() -> TempDir {
    let root = tempdir().unwrap();
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    for script in ["pick.sh", "flow.sh", "review.sh"] {
        fs::copy(repo.join(script), root.path().join(script)).unwrap();
    }
    root
}

fn launcher(root: &Path, script: &str) -> Command {
    let mut cmd = Command::new("bash");
    cmd.arg(root.join(script))
        .env("HOME", root)
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("CARGO_BUILD_TARGET_DIR");
    cmd
}

fn stub(path: impl AsRef<Path>, body: &str) {
    let path = path.as_ref();
    fs::write(path, format!("#!/bin/bash\nset -eu\n{body}\n")).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

fn install_tools(dir: &Path) {
    fs::create_dir_all(dir).unwrap();
    stub(dir.join("arw-focus"), r#"printf '%s\n' "$1""#);
    symlink(env!("CARGO_BIN_EXE_cp-dedup"), dir.join("cp-dedup")).unwrap();
    for tool in ["photo-flow", "photo-review"] {
        stub(dir.join(tool), r#"printf '%s\n' "$@""#);
    }
}

fn assert_success(output: Output, stdout: &str) {
    assert!(output.status.success(), "{output:?}");
    assert_eq!(String::from_utf8(output.stdout).unwrap(), stdout);
}

#[test]
fn pick_verifies_raw_and_jpg_in_the_same_stream() {
    let tmp = package();
    let root = tmp.path();
    install_tools(&root.join("bin"));
    let dest = root.join("rundata/picked");
    fs::create_dir_all(&dest).unwrap();
    for name in ["test shot.ARW", "test shot.JPG"] {
        fs::write(dest.join(name), b"aa").unwrap();
        let mut file = fs::File::create(root.join(name)).unwrap();
        file.write_all(b"bb").unwrap();
        file.set_modified(fs::metadata(dest.join(name)).unwrap().modified().unwrap())
            .unwrap();
    }

    for _ in 0..2 {
        let output = launcher(root, "pick.sh")
            .arg("test shot.ARW")
            .output()
            .unwrap();
        let prefix = dest.join("test shot_1");
        assert_success(output, &format!("{0}.ARW\n{0}.JPG\n", prefix.display()));
        for ext in ["ARW", "JPG"] {
            assert_eq!(
                fs::read(dest.join(format!("test shot.{ext}"))).unwrap(),
                b"aa"
            );
            assert_eq!(fs::read(prefix.with_extension(ext)).unwrap(), b"bb");
        }
        assert_eq!(fs::read_dir(&dest).unwrap().count(), 4);
    }
}

#[test]
fn pick_only_reports_zero_when_the_scan_succeeded() {
    let tmp = package();
    let root = tmp.path();
    let bin = root.join("bin");
    install_tools(&bin);
    let dest = root.join("rundata/picked");
    fs::create_dir_all(&dest).unwrap();
    fs::write(dest.join("old.ARW"), b"old").unwrap();

    let pick = || launcher(root, "pick.sh").arg("empty").output().unwrap();
    let empty = "本次入选 0 张，旧文件保留";
    stub(bin.join("arw-focus"), "exit 0");
    let output = pick();
    assert!(String::from_utf8_lossy(&output.stderr).contains(empty));
    assert!(!String::from_utf8_lossy(&output.stderr).contains("用法"));
    assert_success(output, "");

    for body in ["exit 7", "echo missing.ARW"] {
        stub(bin.join("arw-focus"), body);
        let output = pick();
        assert!(!output.status.success(), "{output:?}");
        assert!(!String::from_utf8_lossy(&output.stderr).contains(empty));
    }
    assert_eq!(fs::read(dest.join("old.ARW")).unwrap(), b"old");
    assert_eq!(fs::read_dir(dest).unwrap().count(), 1);
}

#[test]
fn pick_keeps_copied_files_but_reports_a_late_scan_error() {
    let tmp = package();
    let root = tmp.path();
    install_tools(&root.join("bin"));
    fs::write(root.join("first.ARW"), b"first").unwrap();
    stub(root.join("bin/arw-focus"), "echo first.ARW; exit 7");

    let output = launcher(root, "pick.sh").arg("card").output().unwrap();
    assert!(!output.status.success(), "{output:?}");
    assert!(!String::from_utf8_lossy(&output.stderr).contains("本次入选 0 张"));
    let dest = root.join("rundata/picked/first.ARW");
    assert_eq!(output.stdout, format!("{}\n", dest.display()).as_bytes());
    assert_eq!(fs::read(dest).unwrap(), b"first");
}

fn check_launchers(root: &Path, target: Option<&str>) {
    let run = |script, args: &[&str]| {
        let mut cmd = launcher(root, script);
        if let Some(dir) = target {
            cmd.env("CARGO_TARGET_DIR", dir);
        }
        cmd.args(args).output().unwrap()
    };
    fs::write(root.join("shot.ARW"), b"photo").unwrap();
    let path = root.join("rundata/picked/shot.ARW");
    assert_success(
        run("pick.sh", &["shot.ARW"]),
        &format!("{}\n", path.display()),
    );
    assert_success(run("flow.sh", &["input dir"]), "--raw\ninput dir\n");
    assert_success(run("review.sh", &["run", "dest"]), "run\n--dest\ndest\n");
}

#[test]
fn custom_target_beats_stale_default_with_and_without_cargo() {
    let tmp = package();
    let root = tmp.path();
    let stale = root.join("target/release");
    fs::create_dir_all(&stale).unwrap();
    for name in ["arw-focus", "cp-dedup", "photo-flow", "photo-review"] {
        stub(stale.join(name), "exit 42");
    }
    install_tools(&root.join("custom target/release"));
    check_launchers(root, Some("custom target"));

    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    fs::create_dir(root.join("scripts")).unwrap();
    fs::copy(
        repo.join("scripts/cargo-target-dir.sh"),
        root.join("scripts/cargo-target-dir.sh"),
    )
    .unwrap();
    fs::write(root.join("Cargo.toml"), "[workspace]\n").unwrap();
    fs::create_dir_all(root.join(".cargo/bin")).unwrap();
    stub(
        root.join(".cargo/bin/cargo"),
        r#"
case "$1" in
    build) exit 0 ;;
    metadata) printf '{"target_directory":"%s/custom target"}\n' "$PWD" ;;
    *) exit 1 ;;
esac"#,
    );
    check_launchers(root, Some("custom target"));
    check_launchers(root, None);
}

#[test]
fn package_bin_and_flat_layouts_work_but_directories_are_not_tools() {
    for layout in ["target/release", "bin", "."] {
        let tmp = package();
        install_tools(&tmp.path().join(layout));
        check_launchers(tmp.path(), None);
    }
    let tmp = package();
    let root = tmp.path();
    fs::create_dir(root.join("bin")).unwrap();
    for dir in ["arw-focus", "cp-dedup", "photo-flow", "photo-review"] {
        fs::create_dir(root.join(dir)).unwrap();
        fs::write(root.join("bin").join(dir), b"not executable").unwrap();
    }
    for script in ["pick.sh", "flow.sh", "review.sh"] {
        let output = launcher(root, script).arg("input").output().unwrap();
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("找不到"),
            "{script}: {output:?}"
        );
    }
}

fn pick(root: &Path, sources: &[&str]) -> Output {
    let root_bin = root.join("bin");
    if !root_bin.exists() {
        install_tools(&root_bin);
        // 模拟通过判焦的名单，允许同组 RAW 在流里不相邻。
        stub(
            root_bin.join("arw-focus"),
            r#"for f in "$@"; do
    if [[ "$f" != -v ]]; then printf '%s\n' "$f"; fi
done"#,
        );
    }
    launcher(root, "pick.sh").args(sources).output().unwrap()
}

fn assert_picked(root: &Path, sources: &[&str], names: &[&str]) {
    let dest = root.join("rundata/picked");
    let expected = names
        .iter()
        .map(|name| format!("{}\n", dest.join(name).display()))
        .collect::<String>();
    assert_success(pick(root, sources), &expected);
}

#[test]
fn pick_never_fills_a_raw_or_jpeg_only_group() {
    let tmp = package();
    let root = tmp.path();
    let dest = root.join("rundata/picked");
    for dir in ["A", "B"] {
        fs::create_dir(root.join(dir)).unwrap();
    }
    fs::write(root.join("A/x.ARW"), "A").unwrap();
    assert_picked(root, &["A/x.ARW"], &["x.ARW"]);
    fs::write(root.join("B/x.ARW"), "B").unwrap();
    fs::write(root.join("B/x.JPG"), "B-jpeg").unwrap();
    for _ in 0..2 {
        assert_picked(root, &["B/x.ARW"], &["x_1.ARW", "x_1.JPG"]);
    }
    // 连原 RAW 都完全相同，后来增加的配套也不能塞回旧组。
    fs::write(root.join("A/x.JPG"), "A-jpeg").unwrap();
    assert_picked(root, &["A/x.ARW"], &["x_2.ARW", "x_2.JPG"]);
    assert!(!dest.join("x.JPG").exists());
    for (name, bytes) in [
        ("x.ARW", "A"),
        ("x_1.ARW", "B"),
        ("x_1.JPG", "B-jpeg"),
        ("x_2.ARW", "A"),
        ("x_2.JPG", "A-jpeg"),
    ] {
        assert_eq!(fs::read_to_string(dest.join(name)).unwrap(), bytes);
    }

    // 仅有 JPEG 的旧目录，且大小写、扩展名与本次不同。
    fs::write(dest.join("Y.Jpeg"), "old").unwrap();
    fs::write(root.join("A/y.ARW"), "new").unwrap();
    fs::write(root.join("A/y.jpg"), "new-jpeg").unwrap();
    assert_picked(root, &["A/y.ARW"], &["y_1.ARW", "y_1.jpg"]);
    assert_eq!(fs::read(dest.join("y_1.jpg")).unwrap(), b"new-jpeg");
    assert_eq!(fs::read(dest.join("Y.Jpeg")).unwrap(), b"old");
    assert!(!dest.join("y.ARW").exists());
    assert_eq!(dest.read_dir().unwrap().count(), 8);
}

#[test]
fn pick_requires_matching_source_full_membership_and_all_bytes() {
    let tmp = package();
    let root = tmp.path();
    let dest = root.join("rundata/picked");
    for card in ["A", "B"] {
        fs::create_dir(root.join(card)).unwrap();
        for ext in ["ARW", "JPG"] {
            fs::write(root.join(card).join(format!("x.{ext}")), ext).unwrap();
        }
    }
    assert_picked(
        root,
        &["A/x.ARW", "B/x.ARW"],
        &["x.ARW", "x.JPG", "x_1.ARW", "x_1.JPG"],
    );
    assert_picked(root, &["B/x.ARW"], &["x_1.ARW", "x_1.JPG"]);
    let jpg = root.join("B/x.JPG");
    let time = jpg.metadata().unwrap().modified().unwrap();
    fs::write(&jpg, "NEW").unwrap();
    fs::File::options()
        .write(true)
        .open(&jpg)
        .unwrap()
        .set_modified(time)
        .unwrap();
    assert_picked(root, &["B/x.ARW"], &["x_2.ARW", "x_2.JPG"]);
    assert_eq!(fs::read(dest.join("x_1.JPG")).unwrap(), b"JPG");
    assert_eq!(fs::read(dest.join("x_2.JPG")).unwrap(), b"NEW");
    fs::remove_file(dest.join("x_2.ARW")).unwrap();
    assert_picked(root, &["B/x.ARW"], &["x_3.ARW", "x_3.JPG"]);
    assert!(!dest.join("x_2.ARW").exists());
    fs::remove_file(jpg).unwrap();
    assert_picked(root, &["B/x.ARW"], &["x_4.ARW"]);
    assert_eq!(dest.read_dir().unwrap().count(), 8);
}

#[test]
fn pick_numbers_interleaved_selected_raw_formats_together() {
    let tmp = package();
    let root = tmp.path();
    let dest = root.join("rundata/picked");
    fs::create_dir_all(&dest).unwrap();
    fs::write(dest.join("X.CR3"), "old").unwrap();
    symlink("missing", dest.join("x_1.jpeg")).unwrap();
    for name in ["x.ARW", "x.cr2", "x.CR3", "x.JPG", "other.ARW"] {
        fs::write(root.join(name), name).unwrap();
    }
    for _ in 0..2 {
        assert_picked(
            root,
            &["x.ARW", "other.ARW", "x.cr2", "x.ARW"],
            &["x_2.ARW", "x_2.JPG", "x_2.cr2", "other.ARW"],
        );
    }
    assert_eq!(fs::read(dest.join("X.CR3")).unwrap(), b"old");
    assert!(dest.join("x_1.jpeg").is_symlink());
    assert!(!dest.join("x_2.CR3").exists());
    assert_eq!(dest.read_dir().unwrap().count(), 6);
}

#[test]
fn pick_missing_member_does_not_publish_the_rest_or_block_other_groups() {
    let tmp = package();
    let root = tmp.path();
    let dest = root.join("rundata/picked");
    fs::write(root.join("x.ARW"), "raw").unwrap();
    fs::write(root.join("x.JPG"), "jpg").unwrap();
    fs::write(root.join("ok.ARW"), "ok").unwrap();
    let out = pick(root, &["x.ARW", "ok.ARW", "x.CR3"]);
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    for name in ["x.ARW", "x.JPG", "x.CR3"] {
        assert!(err.contains(name), "{err}");
        assert!(!dest.join(name).exists());
    }
    assert_eq!(fs::read(dest.join("ok.ARW")).unwrap(), b"ok");
    assert_eq!(dest.read_dir().unwrap().count(), 1);
    fs::write(root.join("x.CR3"), "second").unwrap();
    assert_picked(root, &["x.ARW", "x.CR3"], &["x.ARW", "x.JPG", "x.CR3"]);
    assert_picked(root, &["x.CR3", "x.ARW"], &["x.CR3", "x.JPG", "x.ARW"]);
}

#[test]
fn pick_does_not_assume_identical_legacy_files_came_from_this_card() {
    let tmp = package();
    let root = tmp.path();
    let dest = root.join("rundata/picked");
    fs::create_dir_all(&dest).unwrap();
    for name in ["x.ARW", "x.JPG"] {
        fs::write(root.join(name), name).unwrap();
        fs::write(dest.join(name), name).unwrap();
    }
    assert_picked(root, &["x.ARW"], &["x_1.ARW", "x_1.JPG"]);
    fs::remove_file(root.join("rundata/.picked-sources/x_1.src")).unwrap();
    assert_picked(root, &["x.ARW"], &["x_2.ARW", "x_2.JPG"]);
    assert_eq!(dest.read_dir().unwrap().count(), 6);
}

#[test]
fn pick_state_failure_reports_published_files_and_preserves_unrelated_data() {
    let tmp = package();
    let root = tmp.path();
    let state = root.join("rundata/.picked-sources");
    fs::create_dir_all(&state).unwrap();
    fs::write(state.join("x.src"), "unrelated data").unwrap();
    fs::write(root.join("x.ARW"), "raw").unwrap();
    fs::write(root.join("x.JPG"), "jpg").unwrap();
    let out = pick(root, &["x.ARW"]);
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    for part in ["已发布", "x.ARW", "x.JPG", "保存来源记录失败"] {
        assert!(err.contains(part), "{err}");
    }
    assert!(out.stdout.is_empty());
    assert_eq!(fs::read(state.join("x.src")).unwrap(), b"unrelated data");
    assert_eq!(state.read_dir().unwrap().count(), 1);
    assert_picked(root, &["x.ARW"], &["x_1.ARW", "x_1.JPG"]);
}

#[test]
fn pick_concurrent_cards_with_disjoint_extensions_take_distinct_stems() {
    let tmp = package();
    let root = tmp.path();
    install_tools(&root.join("bin"));
    let a = "A/x.ARW";
    let b = "B/x.CR3";
    for dir in ["A", "B"] {
        fs::create_dir(root.join(dir)).unwrap();
    }
    fs::write(root.join(a), "a").unwrap();
    fs::write(root.join(b), "b").unwrap();
    fs::write(root.join("B/x.JPG"), "b-jpeg").unwrap();
    std::thread::scope(|scope| {
        for src in [a, b] {
            scope.spawn(move || {
                let out = pick(root, &[src]);
                assert!(out.status.success(), "{out:?}");
            });
        }
    });
    let dest = root.join("rundata/picked");
    let (first, second) = if dest.join("x.ARW").exists() {
        ("x", "x_1")
    } else {
        ("x_1", "x")
    };
    assert_eq!(fs::read(dest.join(format!("{first}.ARW"))).unwrap(), b"a");
    assert_eq!(fs::read(dest.join(format!("{second}.CR3"))).unwrap(), b"b");
    assert_eq!(
        fs::read(dest.join(format!("{second}.JPG"))).unwrap(),
        b"b-jpeg"
    );
    assert_eq!(dest.read_dir().unwrap().count(), 3);
}

#[test]
fn pick_mixed_case_raws_do_not_publish_the_same_jpg_twice() {
    let tmp = package();
    let root = tmp.path();
    for name in ["X.ARW", "x.CR3", "x.JPG"] {
        fs::write(root.join(name), name).unwrap();
    }
    // 大小写敏感卷上只有 x.CR3 会带出 JPG，其他卷上两份 RAW 都能带出它。
    for sources in [["X.ARW", "x.CR3"], ["x.CR3", "X.ARW"]] {
        let out = pick(root, &sources);
        assert!(out.status.success(), "{out:?}");
        assert_eq!(String::from_utf8_lossy(&out.stdout).lines().count(), 3);
    }
    let dest = root.join("rundata/picked");
    assert_eq!(dest.read_dir().unwrap().count(), 3);
    for name in ["X.ARW", "x.CR3", "x.JPG"] {
        assert_eq!(fs::read_to_string(dest.join(name)).unwrap(), name);
    }
}
