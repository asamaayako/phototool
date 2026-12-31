use std::fs;
use std::process::{Command, Stdio};

#[test]
fn recursive_rescan_never_moves_archived_buckets_again() {
    let temp = tempfile::tempdir().unwrap();
    let output = temp.path().join("rated");
    let archive = |name: &str| {
        image::RgbImage::new(16, 16)
            .save(temp.path().join(name))
            .unwrap();
        let result = Command::new(env!("CARGO_BIN_EXE_photo-rate"))
            .arg(temp.path())
            .arg("-o")
            .arg(&output)
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
        assert_eq!(String::from_utf8(result.stdout).unwrap().lines().count(), 1);
    };
    archive("first.jpg");
    let first = walkdir::WalkDir::new(&output)
        .into_iter()
        .map(Result::unwrap)
        .find(|entry| entry.file_type().is_file())
        .unwrap()
        .into_path();
    let bytes = fs::read(&first).unwrap();
    archive("second.jpg");
    assert_eq!(fs::read(&first).unwrap(), bytes);
}

#[test]
fn concurrent_archives_keep_both_copies_of_each_name() {
    let temp = tempfile::tempdir().unwrap();
    let output = temp.path().join("rated");
    let names = ["a.jpg", "b.jpg"];
    let mut expected = Vec::new();
    let mut children = Vec::new();
    for batch in ["one", "two"] {
        let input = temp.path().join(batch);
        fs::create_dir(&input).unwrap();
        for name in names {
            let file = input.join(name);
            image::RgbImage::new(16, 16).save(&file).unwrap();
            // Distinct bytes, identical decoded pixels and therefore the same score bucket.
            let mut bytes = fs::read(&file).unwrap();
            bytes.extend_from_slice(format!("{batch}/{name}").as_bytes());
            fs::write(&file, &bytes).unwrap();
            expected.push(bytes);
        }
        children.push(
            Command::new(env!("CARGO_BIN_EXE_photo-rate"))
                .arg(input)
                .arg("-o")
                .arg(&output)
                .arg("--no-prefix")
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap(),
        );
    }
    for child in children {
        let result = child.wait_with_output().unwrap();
        assert!(result.status.success(), "{result:?}");
    }
    let mut files = Vec::new();
    let mut actual = Vec::new();
    for entry in walkdir::WalkDir::new(&output) {
        let entry = entry.unwrap();
        if !entry.file_type().is_dir() {
            files.push(entry.file_name().to_string_lossy().into_owned());
            actual.push(fs::read(entry.path()).unwrap());
        }
    }
    files.sort();
    assert_eq!(files, ["a.jpg", "a_1.jpg", "b.jpg", "b_1.jpg"]);
    actual.sort();
    expected.sort();
    assert_eq!(actual, expected);
    for batch in ["one", "two"] {
        assert_eq!(fs::read_dir(temp.path().join(batch)).unwrap().count(), 0);
    }
}

#[cfg(unix)]
#[test]
fn explicit_relative_links_are_rejected_before_any_move() {
    use std::os::unix::fs::symlink;
    use std::path::Path;

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let real = root.join("a.jpg");
    image::RgbImage::new(16, 16).save(&real).unwrap();
    let bytes = fs::read(&real).unwrap();
    fs::create_dir(root.join("aliases")).unwrap();
    for (name, target) in [
        ("example.jpg", "../a.jpg"),
        ("dangling.jpg", "../missing.jpg"),
    ] {
        let link = Path::new("aliases").join(name);
        symlink(target, root.join(&link)).unwrap();
        for args in [&[][..], &["-n"][..]] {
            let output = Command::new(env!("CARGO_BIN_EXE_photo-rate"))
                .current_dir(root)
                .arg(&link)
                .args(["-o", "sort"])
                .args(args)
                .output()
                .unwrap();
            assert!(!output.status.success(), "{output:?}");
            let err = String::from_utf8_lossy(&output.stderr);
            assert!(
                err.contains(name) && err.contains("符号链接") && err.contains("实体文件"),
                "{err}"
            );
            assert!(!root.join("sort").exists());
            assert_eq!(fs::read_link(root.join(&link)).unwrap(), Path::new(target));
            assert_eq!(fs::read(&real).unwrap(), bytes);
        }
    }

    // 目录扫描仍跳过两个链接，普通文件可照常归档。
    let output = Command::new(env!("CARGO_BIN_EXE_photo-rate"))
        .current_dir(root)
        .args([".", "-o", "sort"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(String::from_utf8_lossy(&output.stdout).lines().count(), 1);
    assert!(!real.exists());
    assert!(root.join("aliases/example.jpg").is_symlink());
    assert!(root.join("aliases/dangling.jpg").is_symlink());
}

// 最小 TIFF，IFD0 的两条 LONG 指向同一张可评分的 JPEG。
fn arw_with_preview(jpeg: &[u8]) -> Vec<u8> {
    let mut raw = b"II*\0\x08\0\0\0\x02\0".to_vec();
    for (tag, value) in [(0x0201u16, 38u32), (0x0202, jpeg.len() as u32)] {
        raw.extend(tag.to_le_bytes());
        raw.extend([4, 0, 1, 0, 0, 0]);
        raw.extend(value.to_le_bytes());
    }
    raw.extend([0; 4]);
    raw.extend(jpeg);
    raw
}

#[test]
fn archive_keeps_incomplete_groups_separate_in_plan_and_on_disk() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let rated = root.join("rated");
    let jpeg = root.join("preview.jpg");
    image::RgbImage::new(16, 16).save(&jpeg).unwrap();
    let mut bytes = fs::read(jpeg).unwrap();
    bytes.resize(4096, 0);
    let arw = arw_with_preview(&bytes);
    let run = |input: &str, dry: bool| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_photo-rate"));
        cmd.current_dir(root).args([input, "-o", "rated"]);
        if dry {
            cmd.arg("-n");
        }
        let out = cmd.output().unwrap();
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).unwrap()
    };
    fs::create_dir(root.join("A")).unwrap();
    fs::write(root.join("A/X.ARW"), &arw).unwrap();
    fs::write(root.join("A/y.jpg"), &bytes).unwrap();
    let first = run("A", false);
    let bucket = first.split('\t').nth(1).unwrap().parse::<u8>().unwrap();
    let target = |name: &str| {
        rated
            .join(bucket.to_string())
            .join(format!("{bucket:02}_{name}"))
    };
    assert_eq!(fs::read(target("X.ARW")).unwrap(), arw);
    assert_eq!(fs::read(target("y.jpg")).unwrap(), bytes);
    fs::write(target("x_1.cR3"), b"occupied").unwrap();

    for n in [1, 2] {
        // 两个同名来源在一次运行中竞争另一个 stem，重复导入仍保留每一份。
        for (dir, files) in [
            (
                "B",
                &[
                    "x.ARW", "x.JPG", "x.CR2", "Y.ARW", "y.jpg", "z.ARW", "z.JPG",
                ][..],
            ),
            ("C", &["Z.CR3", "z.JPEG"][..]),
        ] {
            let input = root.join("cards").join(dir);
            fs::create_dir_all(&input).unwrap();
            for name in files {
                let data = if name.to_lowercase().contains(".j") {
                    bytes.clone()
                } else {
                    format!("{dir}/{name}").into_bytes()
                };
                fs::write(input.join(name), data).unwrap();
            }
        }
        let plan = run("cards", true);
        assert!(root.join("cards/B/x.ARW").exists());
        assert_eq!(plan, run("cards", false));
        assert_eq!(plan.lines().count(), 9);
        let z = if n == 1 { "z" } else { "z_2" };
        for (name, expected) in [
            (format!("x_{}.ARW", n + 1), b"B/x.ARW".as_slice()),
            (format!("x_{}.CR2", n + 1), b"B/x.CR2"),
            (format!("x_{}.JPG", n + 1), &bytes),
            (format!("Y_{n}.ARW"), b"B/Y.ARW"),
            (format!("y_{n}.jpg"), &bytes),
            (format!("{z}.ARW"), b"B/z.ARW"),
            (format!("{z}.JPG"), &bytes),
            (format!("Z_{}.CR3", 2 * n - 1), b"C/Z.CR3"),
            (format!("z_{}.JPEG", 2 * n - 1), &bytes),
        ] {
            assert_eq!(
                fs::read(target(&name)).unwrap_or_else(|e| panic!("{name}: {e}")),
                expected
            );
        }
        for dir in ["cards/B", "cards/C"] {
            assert_eq!(root.join(dir).read_dir().unwrap().count(), 0);
        }
    }
    assert_eq!(fs::read(target("X.ARW")).unwrap(), arw);
    assert_eq!(fs::read(target("y.jpg")).unwrap(), bytes);
    assert_eq!(fs::read(target("x_1.cR3")).unwrap(), b"occupied");
    assert!(!target("x.JPG").exists());
    assert!(!target("Y.ARW").exists());
}

#[test]
fn restart_finds_a_paused_move_before_rescoring_even_when_sources_are_gone() {
    let temp = tempfile::tempdir().unwrap();
    let bucket = temp.path().join("rated/9");
    fs::create_dir_all(&bucket).unwrap();
    let pending = bucket.join(".photo-rate.pending");
    let mappings = b"photo-rate (bytes, source -> target)\n3 \"a.ARW\" -> \"rated/9/a.ARW\"\n";
    fs::write(&pending, mappings).unwrap();
    fs::write(bucket.join("a.ARW"), b"raw").unwrap();
    for dry in [false, true] {
        let mut cli = Command::new(env!("CARGO_BIN_EXE_photo-rate"));
        cli.current_dir(temp.path()).args(["a.ARW", "-o", "rated"]);
        if dry {
            cli.arg("-n");
        }
        let result = cli.output().unwrap();
        assert_eq!(result.status.code(), Some(2));
        assert!(String::from_utf8_lossy(&result.stderr).contains("9/.photo-rate.pending"));
        assert!(result.stdout.is_empty());
        assert_eq!(fs::read(&pending).unwrap(), mappings);
        assert_eq!(fs::read(bucket.join("a.ARW")).unwrap(), b"raw");
    }
}

#[cfg(unix)]
#[test]
fn term_before_commit_leaves_the_entire_source_group_in_place() {
    use std::io::{BufRead, BufReader, Read};
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let source = root.join("card");
    fs::create_dir(&source).unwrap();
    fs::write(source.join("x.ARW"), b"raw").unwrap();
    image::RgbImage::new(16, 16)
        .save(source.join("x.jpg"))
        .unwrap();
    let jpg = fs::read(source.join("x.jpg")).unwrap();
    let mut locks = Vec::new();
    for n in 1..=10 {
        let path = root.join("rated").join(n.to_string());
        fs::create_dir_all(&path).unwrap();
        let lock = fs::File::open(path).unwrap();
        lock.lock().unwrap();
        locks.push(lock);
    }
    let mut child = Command::new(env!("CARGO_BIN_EXE_photo-rate"))
        .current_dir(root)
        .args(["card", "-o", "rated", "-v"])
        .stderr(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut log = BufReader::new(child.stderr.take().unwrap());
    assert!(
        log.by_ref()
            .lines()
            .any(|line| line.unwrap().contains("NIMA"))
    );
    assert!(
        Command::new("/bin/kill")
            .args(["-TERM", &child.id().to_string()])
            .status()
            .unwrap()
            .success()
    );
    drop(locks);
    let result = child.wait_with_output().unwrap();
    assert_eq!(result.status.code(), Some(130));
    assert!(result.stdout.is_empty());
    assert_eq!(fs::read(source.join("x.ARW")).unwrap(), b"raw");
    assert_eq!(fs::read(source.join("x.jpg")).unwrap(), jpg);
    for n in 1..=10 {
        assert_eq!(
            root.join("rated")
                .join(n.to_string())
                .read_dir()
                .unwrap()
                .count(),
            0
        );
    }
}
