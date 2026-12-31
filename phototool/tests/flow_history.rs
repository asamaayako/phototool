#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::Command;

use photo_review::{ReviewState, load_manifest};

struct Fixture(PathBuf);

impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

// Use the real Flow and Retouch workers from this build, even on a clean cargo test.
#[test]
fn rerunning_after_moving_outputs_never_rebinds_a_review_item() {
    let dir = std::env::temp_dir().join(format!("flow-history-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let fixture = Fixture(dir);
    let dir = &fixture.0;
    let tool = dir.join("phototool");
    let binary = env!("CARGO_BIN_EXE_phototool");
    if fs::hard_link(binary, &tool).is_err() {
        fs::copy(binary, &tool).unwrap();
    }
    let retouch = dir.join("photo-retouch");
    fs::write(
        &retouch,
        "#!/bin/sh\nexport PHOTOTOOL_WORKER=photo-retouch\nexec ./phototool \"$@\"\n",
    )
    .unwrap();
    fs::set_permissions(retouch, fs::Permissions::from_mode(0o755)).unwrap();
    let run = dir.join("run");
    let flow = || {
        let status = Command::new(&tool)
            .current_dir(dir)
            .env("PHOTOTOOL_WORKER", "photo-flow")
            .args(["0001.jpg", "-o", "run", "--alpha", "0", "--beauty", "0"])
            .status()
            .unwrap();
        assert!(status.success());
    };
    let input = |color| {
        let image = photo_develop::DevelopedImage {
            width: 16,
            height: 16,
            pixels: vec![color; 256],
        };
        fs::write(
            dir.join("0001.jpg"),
            photo_develop::encode_jpeg(&image, 95).unwrap(),
        )
        .unwrap();
    };
    input([1.0, 0.0, 0.0]);
    flow();
    let mut review = ReviewState::new(run.clone(), load_manifest(&run).unwrap());
    let first = run.join("retouched/0001_retouched.jpg");
    let recipe = first.with_extension("json");
    let original = fs::read(&recipe).unwrap();
    fs::rename(&first, dir.join("moved.jpg")).unwrap();
    flow();
    assert_eq!(fs::read(recipe).unwrap(), original);
    assert!(!first.exists());
    review.refresh().unwrap();
    assert_eq!(review.len(), 2);
    assert!(!review.current_item().unwrap().can_accept());
    review.next();
    assert!(review.current_item().unwrap().can_accept());
    assert_eq!(
        review.current_item().unwrap().item.target.as_deref(),
        Some("retouched/0001_retouched_1.jpg")
    );

    // With both JPEGs and recipes gone, only the manifest reserves their names.
    fs::rename(run.join("retouched"), dir.join("archive")).unwrap();
    input([0.0, 1.0, 0.0]);
    flow();
    let items = load_manifest(&run).unwrap();
    assert_eq!(items.len(), 3);
    assert!(!items[0].can_accept() && !items[1].can_accept());
    assert!(items[2].can_accept());
    assert_eq!(
        items[2].item.target.as_deref(),
        Some("retouched/0001_retouched_2.jpg")
    );
    assert_eq!(
        items[2].item.recipe.as_deref(),
        Some("retouched/0001_retouched_2.json")
    );
    assert_ne!(
        fs::read(dir.join("moved.jpg")).unwrap(),
        fs::read(items[2].target_path.as_ref().unwrap()).unwrap()
    );
}

#[test]
fn closing_the_worker_pipe_keeps_the_first_pair_and_withholds_the_batch_report() {
    use std::io::{BufRead, BufReader};
    use std::process::Stdio;

    let dir = std::env::temp_dir().join(format!("worker-stop-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let fixture = Fixture(dir);
    let dir = &fixture.0;
    for (file, size) in [("a.jpg", 16), ("b.jpg", 512)] {
        let image = photo_develop::DevelopedImage {
            width: size,
            height: size,
            pixels: vec![[0.5, 0.2, 0.1]; (size * size) as usize],
        };
        photo_develop::write_jpeg(&dir.join(file), &image, 90).unwrap();
    }
    let mut child = Command::new(env!("CARGO_BIN_EXE_phototool"))
        .current_dir(dir)
        .env("PHOTOTOOL_WORKER", "photo-retouch")
        .env("PHOTOTOOL_STOP_PIPE", "1")
        .args([
            "a.jpg",
            "b.jpg",
            "-o",
            "out",
            "--alpha",
            "0",
            "--beauty",
            "0",
            "--save-recipe",
            "--report-jsonl",
            "report.jsonl",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    stdout.read_line(&mut line).unwrap();
    assert!(line.contains("a_retouched.jpg"), "{line}");
    drop(child.stdin.take());
    let result = child.wait_with_output().unwrap();
    assert_eq!(result.status.code(), Some(130), "{result:?}");
    assert!(dir.join("out/a_retouched.jpg").is_file());
    assert!(dir.join("out/a_retouched.json").is_file());
    assert_eq!(dir.join("out").read_dir().unwrap().count(), 2);
    assert!(!dir.join("report.jsonl").exists());
    assert_eq!(dir.read_dir().unwrap().count(), 3);
}
