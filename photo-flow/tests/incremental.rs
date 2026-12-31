#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::Command;

use photo_flow::{MANIFEST_FILE, Manifest, REPORT_FILE};
use tempfile::TempDir;

// Test groups have one JPEG and optionally a RAW sibling. Record the actual
// arguments and emit a JSONL record, target and recipe for each JPEG.
const RETOUCH: &str = r#"#!/bin/sh
set -eu
: > inputs
while [ "$1" != -o ]; do
    echo "$1" >> calls
    if [ -d "$1" ]; then
        printf '%s\n' "$1"/*.jpg >> inputs
    else
        printf '%s\n' "$1" >> inputs
    fi
    shift
done
out=$2
report=$5
mkdir -p "$out"
while IFS= read -r src; do
    case "$src" in *.jpg) ;; *) continue ;; esac
    name="$out/$(basename "$report")-$(basename "$src" .jpg)"
    cp "$src" "$name.jpg"
    echo '{}' > "$name.json"
    case " $* " in
        *" --raw "*) if [ -f "${src%.jpg}.ARW" ]; then src="${src%.jpg}.ARW"; fi ;;
    esac
    printf '{"status":"ok","source":"%s","target":"%s.jpg"}\n' "$src" "$name" >> "$report"
done < inputs
"#;

struct Fixture {
    dir: TempDir,
    root: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("rundata/flow");
        fs::create_dir_all(dir.path().join("rundata/picked")).unwrap();
        fs::copy(
            env!("CARGO_BIN_EXE_photo-flow"),
            dir.path().join("photo-flow"),
        )
        .unwrap();
        let script = dir.path().join("photo-retouch");
        fs::write(&script, RETOUCH).unwrap();
        fs::set_permissions(script, fs::Permissions::from_mode(0o755)).unwrap();
        let fixture = Self { dir, root };
        fixture.add_jpeg("a.jpg");
        fixture
    }

    fn add_jpeg(&self, name: &str) {
        image::RgbImage::new(8, 8)
            .save(self.dir.path().join("rundata/picked").join(name))
            .unwrap();
    }

    fn run(&self, args: &[&str]) -> String {
        self.run_with_code(args, 0)
    }

    fn run_with_code(&self, args: &[&str], code: i32) -> String {
        let output = Command::new(self.dir.path().join("photo-flow"))
            .current_dir(self.dir.path())
            .args(args)
            .output()
            .unwrap();
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert_eq!(output.status.code(), Some(code), "{args:?}: {stderr}");
        stderr
    }

    fn manifest(&self) -> Manifest {
        serde_json::from_slice(&fs::read(self.root.join(MANIFEST_FILE)).unwrap()).unwrap()
    }
}

#[test]
fn unchanged_run_needs_no_retouch_and_leaves_files_untouched() {
    let f = Fixture::new();
    f.add_jpeg("b.jpg");
    f.run(&[]);
    let manifest = fs::read(f.root.join(MANIFEST_FILE)).unwrap();
    let report = fs::read(f.root.join(REPORT_FILE)).unwrap();
    assert_eq!(f.manifest().items.len(), 2);
    fs::remove_file(f.dir.path().join("photo-retouch")).unwrap();

    // Alternate path spelling, explicit default values and verbosity are immaterial.
    let input = f.dir.path().join("rundata/picked");
    let summary = f.run(&[
        input.to_str().unwrap(),
        "--beauty",
        "0.50",
        "-v",
        "--jobs",
        "4",
    ]);
    assert!(summary.contains("处理 0 组，跳过 2 组，本次新增 0 项，成功 0 项，失败 0 项"));
    assert!(summary.contains("JSONL 报告：本次未生成"));
    assert_eq!(manifest, fs::read(f.root.join(MANIFEST_FILE)).unwrap());
    assert_eq!(report, fs::read(f.root.join(REPORT_FILE)).unwrap());
    assert!(!f.root.join("retouch-report_1.jsonl").exists());
}

#[test]
fn parallel_batch_matches_serial_including_item_failure() {
    let f = Fixture::new();
    for (name, color) in [("e", [255, 0, 0]), ("b", [0, 255, 0]), ("d", [0, 0, 255])] {
        image::RgbImage::from_pixel(8, 8, image::Rgb(color))
            .save(f.dir.path().join(format!("rundata/picked/{name}.jpg")))
            .unwrap();
    }
    fs::write(f.dir.path().join("rundata/picked/c.jpg"), b"invalid jpeg").unwrap();
    // Keep the same input stamps and absolute output paths for an exact comparison.
    let run = |jobs: &str| {
        fs::create_dir_all(f.root.join("thumbs")).unwrap();
        fs::write(f.root.join("thumbs/0007-before.jpg"), b"old").unwrap();
        f.run_with_code(&["--jobs", jobs], 1)
    };
    let serial = run("1");
    let saved = f.dir.path().join("serial");
    fs::rename(&f.root, &saved).unwrap();
    let parallel = run("3");
    assert_eq!(parallel, serial);
    assert!(parallel.contains("处理 5 组，跳过 0 组，本次新增 5 项，成功 4 项，失败 1 项"));
    assert_eq!(
        fs::read_to_string(f.dir.path().join("calls")).unwrap(),
        "rundata/picked\nrundata/picked\n"
    );
    for path in [MANIFEST_FILE, REPORT_FILE] {
        assert_eq!(
            fs::read(f.root.join(path)).unwrap(),
            fs::read(saved.join(path)).unwrap()
        );
    }
    let items = f.manifest().items;
    assert_eq!(items.len(), 5);
    for (i, item) in items.iter().enumerate() {
        assert_eq!(item.id, format!("{:04}", i + 8));
        assert_eq!(
            item.source,
            format!("rundata/picked/{}.jpg", ['a', 'b', 'c', 'd', 'e'][i])
        );
        if i == 2 {
            assert_eq!(item.status, "failed");
            assert!(
                item.error
                    .as_ref()
                    .unwrap()
                    .contains("生成 after 缩略图失败")
            );
            continue;
        }
        assert_eq!(item.status, "ok");
        for thumb in [&item.before_thumb, &item.after_thumb] {
            let path = thumb.as_ref().unwrap();
            assert_eq!(
                fs::read(f.root.join(path)).unwrap(),
                fs::read(saved.join(path)).unwrap()
            );
        }
    }
}

#[test]
fn parallel_raw_jobs_overlap_but_warnings_and_items_follow_the_report() {
    let f = Fixture::new();
    f.add_jpeg("b.jpg");
    for name in ["a.ARW", "b.ARW"] {
        fs::write(f.dir.path().join("rundata/picked").join(name), b"fake raw").unwrap();
    }
    // Hold the first before job until the second reaches stats. Bound the wait
    // so a regression to serial execution fails instead of hanging the suite.
    let script = f.dir.path().join("photo-develop");
    fs::write(
        &script,
        r#"#!/bin/sh
set -eu
case "$1:$2" in
    rundata/picked/a.ARW:-o)
        test "$(basename "$3")" = before-0001
        i=0
        while [ ! -f b-stats ]; do
            i=$((i+1))
            [ "$i" -lt 500 ] || exit 1
            sleep 0.01
        done
        cp rundata/picked/a.jpg "$3/developed.jpg" ;;
    rundata/picked/a.ARW:--stats) echo "a stats failed" >&2; exit 1 ;;
    rundata/picked/b.ARW:-o)
        test "$(basename "$3")" = before-0002
        echo "b before failed" >&2; exit 1 ;;
    rundata/picked/b.ARW:--stats) touch b-stats; echo '{"sample":2}' ;;
    *) exit 2 ;;
esac
"#,
    )
    .unwrap();
    fs::set_permissions(script, fs::Permissions::from_mode(0o755)).unwrap();

    let stderr = f.run(&["--raw", "--jobs", "16"]);
    assert!(
        stderr.starts_with("a stats failed\nb before failed\n"),
        "{stderr}"
    );
    assert!(stderr.contains("成功 2 项，失败 0 项"));
    let items = f.manifest().items;
    assert_eq!(items[0].source, "rundata/picked/a.ARW");
    assert_eq!(
        items[0].before_thumb.as_deref(),
        Some("thumbs/0001-before.jpg")
    );
    assert!(items[0].raw_stats.is_none());
    assert_eq!(items[1].source, "rundata/picked/b.ARW");
    assert!(items[1].before_thumb.is_none());
    assert_eq!(items[1].raw_stats, Some(serde_json::json!({"sample": 2})));
    assert!(!f.root.join(".tmp").exists());
}

#[test]
fn partial_run_passes_only_new_or_changed_groups_with_all_siblings() {
    let f = Fixture::new();
    f.run(&[]);
    f.add_jpeg("b.jpg");
    assert!(f.run(&[]).contains("处理 1 组，跳过 1 组，本次新增 1 项"));
    let report = fs::read_to_string(f.root.join("retouch-report_1.jsonl")).unwrap();
    assert_eq!(report.lines().count(), 1);
    assert!(report.contains("b.jpg"));

    let raw = f.dir.path().join("rundata/picked/a.ARW");
    fs::write(&raw, b"raw").unwrap();
    assert!(f.run(&[]).contains("处理 1 组，跳过 1 组"));
    assert_eq!(
        fs::read_to_string(f.dir.path().join("calls")).unwrap(),
        "rundata/picked\nrundata/picked/b.jpg\nrundata/picked/a.ARW\nrundata/picked/a.jpg\n"
    );
    fs::write(raw, b"changed raw").unwrap();
    assert!(f.run(&[]).contains("处理 1 组，跳过 1 组"));
    let manifest = f.manifest();
    let ids: Vec<_> = manifest.items.iter().map(|i| i.id.as_str()).collect();
    assert_eq!(ids, ["0001", "0002", "0003", "0004"]);
}

#[test]
fn changed_settings_and_force_append_without_invalidating_history() {
    let f = Fixture::new();
    f.run(&[]);
    assert!(f.run(&["--alpha", "0.5"]).contains("处理 1 组，跳过 0 组"));
    assert!(f.run(&[]).contains("处理 0 组，跳过 1 组"));
    assert!(f.run(&["--force"]).contains("处理 1 组，跳过 0 组"));
    assert_eq!(f.manifest().items.len(), 3);
    assert!(f.run(&["--new-out"]).contains("处理 1 组，跳过 0 组"));
    assert!(
        f.dir
            .path()
            .join("rundata/flow_1")
            .join(MANIFEST_FILE)
            .is_file()
    );
}

#[test]
fn retouch_options_and_edits_to_recipe_or_model_invalidate_reuse() {
    let f = Fixture::new();
    f.run(&[]);
    let model = f.dir.path().join("model.onnx");
    let recipe = f.dir.path().join("develop.json");
    fs::write(&model, b"model").unwrap();
    fs::write(&recipe, b"{}").unwrap();
    for options in [
        &["--beauty", "0"][..],
        &["--no-face-wb"],
        &["--eyes", "0.3"],
        &["--background", "0.4"],
        &["--raw"],
        &["--raw", "--develop-recipe", "develop.json"],
        &["--model", "model.onnx"],
    ] {
        assert!(
            f.run(options).contains("处理 1 组，跳过 0 组"),
            "{options:?}"
        );
        assert!(
            f.run(options).contains("处理 0 组，跳过 1 组"),
            "{options:?}"
        );
    }
    fs::write(model, b"updated model").unwrap();
    fs::write(recipe, br#"{"version":1}"#).unwrap();
    assert!(f.run(&["--model", "model.onnx"]).contains("处理 1 组"));
    assert!(
        f.run(&["--raw", "--develop-recipe", "develop.json"])
            .contains("处理 1 组")
    );
}

#[test]
fn missing_outputs_failed_and_legacy_items_are_retried() {
    let f = Fixture::new();
    f.run(&[]);
    let path = f.root.join(MANIFEST_FILE);
    for field in [
        "target",
        "before_thumb",
        "after_thumb",
        "status",
        "fingerprint",
    ] {
        let mut data: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        let item = data["items"].as_array_mut().unwrap().last_mut().unwrap();
        match field {
            "status" => item["status"] = "failed".into(),
            "fingerprint" => {
                item.as_object_mut().unwrap().remove(field);
            }
            _ => fs::remove_file(f.root.join(item[field].as_str().unwrap())).unwrap(),
        }
        fs::write(&path, serde_json::to_vec(&data).unwrap()).unwrap();
        assert!(f.run(&[]).contains("处理 1 组，跳过 0 组"), "{field}");
    }
    let manifest = f.manifest();
    assert_eq!(manifest.items.len(), 6);
    assert_eq!(manifest.items[3].status, "failed");
    assert!(manifest.items[4].fingerprint.is_none());
    assert!(manifest.items[5].fingerprint.is_some());
    assert!(f.run(&[]).contains("处理 0 组，跳过 1 组"));
}
