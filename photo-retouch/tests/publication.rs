use std::fs;
use std::path::Path;
use std::process::Command;

fn retouch(root: &Path) -> Command {
    let mut cli = Command::new(env!("CARGO_BIN_EXE_photo-retouch"));
    cli.current_dir(root).args([
        "sample.jpg",
        "--alpha",
        "0",
        "--beauty",
        "0",
        "-o",
        "out",
        "--save-recipe",
        "--report-jsonl",
        "report.jsonl",
    ]);
    cli
}

#[cfg(unix)]
#[test]
fn term_and_kill_while_staging_never_expose_jpeg_recipe_or_partial_report() {
    use std::os::unix::process::ExitStatusExt;
    use std::process::Stdio;
    use std::time::{Duration, Instant};

    for signal in ["-TERM", "-KILL"] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let out = root.join("out");
        fs::create_dir(&out).unwrap();
        let old = out.join("sample_retouched.jpg");
        fs::write(&old, b"previous").unwrap();
        let target = out.join("sample_retouched_1.jpg");
        image::RgbImage::from_fn(512, 384, |x, y| {
            image::Rgb([(x * y) as u8, (11 * y) as u8, (29 * x) as u8])
        })
        .save(root.join("sample.jpg"))
        .unwrap();

        // Hold the publication lock so even a fast encoder cannot win the race
        // between observing staged bytes and delivering the signal.
        let lock = fs::File::open(&out).unwrap();
        lock.lock().unwrap();
        let mut child = retouch(root).stderr(Stdio::piped()).spawn().unwrap();
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            assert!(!target.exists() && !target.with_extension("json").exists());
            assert!(!root.join("report.jsonl").exists());
            if out.read_dir().unwrap().flatten().any(|e| {
                e.path().extension().is_some_and(|ext| ext == "part")
                    && e.metadata().is_ok_and(|m| m.len() > 0)
            }) {
                break;
            }
            assert!(child.try_wait().unwrap().is_none());
            assert!(Instant::now() < deadline, "no staged JPEG");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(
            Command::new("/bin/kill")
                .args([signal, &child.id().to_string()])
                .status()
                .unwrap()
                .success()
        );
        drop(lock);
        let result = child.wait_with_output().unwrap();
        assert_eq!(fs::read(&old).unwrap(), b"previous");
        assert!(!target.exists() && !target.with_extension("json").exists());
        assert!(!root.join("report.jsonl").exists());
        if signal == "-TERM" {
            assert_eq!(result.status.code(), Some(130), "{result:?}");
            assert_eq!(out.read_dir().unwrap().count(), 1);
            assert_eq!(root.read_dir().unwrap().count(), 2);
        } else {
            assert_eq!(result.status.signal(), Some(9));
            for entry in out.read_dir().unwrap().flatten() {
                if entry.path() != old {
                    assert!(entry.file_name().to_string_lossy().starts_with('.'));
                    assert_eq!(entry.path().extension().unwrap(), "part");
                }
            }
        }
        let rerun = retouch(root).output().unwrap();
        assert!(rerun.status.success(), "{rerun:?}");
        image::open(&target).unwrap();
        assert!(target.with_extension("json").is_file());
        let report: serde_json::Value =
            serde_json::from_slice(&fs::read(root.join("report.jsonl")).unwrap()).unwrap();
        assert_eq!(report["status"], "ok");
    }
}

#[test]
fn restart_pauses_on_an_interrupted_pair_even_without_save_recipe() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let out = root.join("out");
    fs::create_dir(&out).unwrap();
    image::RgbImage::new(8, 8)
        .save(root.join("sample.jpg"))
        .unwrap();
    let marker = out.join(".photo-retouch.pending");
    fs::write(&marker, b"interrupted").unwrap();
    let recipe = out.join("sample_retouched.json");
    fs::write(&recipe, b"previous recipe").unwrap();
    for result in [
        retouch(root).output().unwrap(),
        Command::new(env!("CARGO_BIN_EXE_photo-retouch"))
            .current_dir(root)
            .args(["sample.jpg", "-o", "out", "--alpha", "0", "--beauty", "0"])
            .output()
            .unwrap(),
    ] {
        assert_eq!(result.status.code(), Some(2), "{result:?}");
        assert!(String::from_utf8_lossy(&result.stderr).contains(".photo-retouch.pending"));
        assert_eq!(fs::read(&recipe).unwrap(), b"previous recipe");
        assert_eq!(fs::read(&marker).unwrap(), b"interrupted");
        assert_eq!(out.read_dir().unwrap().count(), 2);
        assert!(!root.join("report.jsonl").exists());
    }
}

#[cfg(unix)]
#[test]
fn unwritable_output_reports_failure_without_exposing_or_deleting_images() {
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let out = root.join("out");
    fs::create_dir(&out).unwrap();
    fs::write(out.join("sample_retouched.jpg"), b"existing").unwrap();
    image::RgbImage::new(8, 8)
        .save(root.join("sample.jpg"))
        .unwrap();
    fs::set_permissions(&out, fs::Permissions::from_mode(0o555)).unwrap();
    if fs::File::create_new(out.join("probe")).is_ok() {
        // Privileged users can write through the mode bits.
        fs::set_permissions(&out, fs::Permissions::from_mode(0o755)).unwrap();
        return;
    }
    let result = retouch(root).output().unwrap();
    fs::set_permissions(&out, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(result.status.code(), Some(1), "{result:?}");
    assert!(result.stdout.is_empty());
    let report: serde_json::Value =
        serde_json::from_slice(&fs::read(root.join("report.jsonl")).unwrap()).unwrap();
    assert_eq!(report["status"], "error");
    assert!(report["target"].is_null());
    assert_eq!(
        fs::read(out.join("sample_retouched.jpg")).unwrap(),
        b"existing"
    );
    assert_eq!(out.read_dir().unwrap().count(), 1);
    assert_eq!(root.read_dir().unwrap().count(), 3);
}
