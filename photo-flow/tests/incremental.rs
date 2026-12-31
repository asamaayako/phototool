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
fn overlapping_directories_are_rejected_before_creating_a_run() {
    let f = Fixture::new();
    let input = f.dir.path().join("rundata/picked");
    let original = fs::read(input.join("a.jpg")).unwrap();
    std::os::unix::fs::symlink(&input, f.dir.path().join("alias")).unwrap();
    for output in [
        "rundata/picked",
        "rundata",
        "rundata/picked/flow",
        "alias/new/flow",
        "absent/../rundata/picked/flow",
    ] {
        let err = f.run_with_code(&["-o", output, "--force"], 2);
        assert!(
            err.contains("输入目录") && err.contains("输出目录"),
            "{err}"
        );
    }
    assert!(!f.dir.path().join("calls").exists());
    assert!(!f.dir.path().join("absent").exists());
    assert!(!input.join("flow").exists());
    assert!(!input.join(".photo-flow.lock").exists());
    assert_eq!(fs::read(input.join("a.jpg")).unwrap(), original);
}

#[test]
fn redirected_run_subdirectories_cannot_feed_outputs_back_into_inputs() {
    for child in ["thumbs", "retouched"] {
        let f = Fixture::new();
        let input = f.dir.path().join("rundata/picked");
        fs::create_dir_all(&f.root).unwrap();
        std::os::unix::fs::symlink(&input, f.root.join(child)).unwrap();
        let error = f.run_with_code(&[], 2);
        assert!(
            error.contains("输入目录") && error.contains(child),
            "{error}"
        );
        assert!(!f.dir.path().join("calls").exists());
        assert_eq!(fs::read_dir(input).unwrap().count(), 1);
    }
}

#[test]
fn recursive_runs_ignore_old_flow_trees_but_allow_explicit_targets() {
    let f = Fixture::new();
    f.run(&[]);
    let target = f.root.join(f.manifest().items[0].target.as_ref().unwrap());
    let bytes = fs::read(&target).unwrap();
    let moved = f.dir.path().join("rundata/picked/old");
    fs::rename(&f.root, &moved).unwrap();
    let target = moved.join(target.strip_prefix(&f.root).unwrap());
    for sub in [".tmp", ".photo-flow-orphan/before-0001"] {
        fs::create_dir_all(moved.join(sub)).unwrap();
        fs::write(moved.join(sub).join("extra.jpg"), &bytes).unwrap();
    }
    assert!(f.run(&[]).contains("本次新增 1 项"));
    for _ in 0..2 {
        assert!(f.run(&[]).contains("跳过 1 组，本次新增 0 项"));
    }
    assert!(f.run(&["--force"]).contains("本次新增 1 项"));
    assert_eq!(f.manifest().items.len(), 2);
    assert!(f.run(&[target.to_str().unwrap()]).contains("本次新增 1 项"));
    assert_eq!(fs::read(target).unwrap(), bytes);
    assert_eq!(fs::read(moved.join(".tmp/extra.jpg")).unwrap(), bytes);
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
fn existing_tmp_and_its_inputs_survive_success_and_failure() {
    let f = Fixture::new();
    let tmp = f.root.join(".tmp");
    fs::create_dir_all(tmp.join("before-0")).unwrap();
    fs::write(tmp.join("sentinel"), b"user file").unwrap();
    fs::write(tmp.join("before-0/sentinel"), b"user subdirectory").unwrap();
    let source = tmp.join("original.jpg");
    image::RgbImage::new(8, 8).save(&source).unwrap();
    let original = fs::read(&source).unwrap();
    f.run(&[source.to_str().unwrap()]);
    fs::write(f.dir.path().join("rundata/picked/bad.jpg"), b"invalid").unwrap();
    f.run_with_code(&[], 1);
    assert_eq!(fs::read(source).unwrap(), original);
    assert_eq!(fs::read(tmp.join("sentinel")).unwrap(), b"user file");
    assert_eq!(
        fs::read(tmp.join("before-0/sentinel")).unwrap(),
        b"user subdirectory"
    );
}

#[test]
fn parallel_raw_jobs_overlap_but_warnings_and_items_follow_the_report() {
    let f = Fixture::new();
    f.add_jpeg("b.jpg");
    image::RgbImage::from_pixel(8, 8, image::Rgb([255, 0, 0]))
        .save(f.dir.path().join("rundata/picked/c.jpg"))
        .unwrap();
    let old = f.root.join(".tmp/before-0001");
    fs::create_dir_all(&old).unwrap();
    fs::write(old.join("sentinel.jpg"), b"old").unwrap();
    for name in ["a.ARW", "b.ARW", "c.ARW"] {
        fs::write(f.dir.path().join("rundata/picked").join(name), b"fake raw").unwrap();
    }
    // Hold the first before job until both other jobs reach stats. Bound waits
    // so a regression to serial execution fails instead of hanging the suite.
    let script = f.dir.path().join("photo-develop");
    fs::write(
        &script,
        r#"#!/bin/sh
set -eu
wait_for_file() {
    i=0
    while [ ! -f "$1" ]; do
        i=$((i+1))
        [ "$i" -lt 500 ] || exit 1
        sleep 0.01
    done
}
case "$1:$2" in
    rundata/picked/a.ARW:-o)
        test "$(basename "$3")" = before-0001
        cp rundata/picked/a.jpg "$3/developed.jpg"
        echo "unrelated" > "$3/unrelated.jpg"
        echo "$3" > a-job
        wait_for_file b-stats
        wait_for_file c-stats
        echo "$3/developed.jpg" ;;
    rundata/picked/a.ARW:--stats) echo "a stats failed" >&2; exit 1 ;;
    rundata/picked/b.ARW:-o)
        test "$(basename "$3")" = before-0002
        wait_for_file a-job
        echo "$3" > b-job
        echo "partial" > "$3/partial.jpg"
        echo "b before failed" >&2; exit 1 ;;
    rundata/picked/b.ARW:--stats) touch b-stats; echo '{"sample":2}' ;;
    rundata/picked/c.ARW:-o)
        wait_for_file a-job
        cp rundata/picked/c.jpg "$3/developed.jpg"
        echo "$3/developed.jpg" ;;
    rundata/picked/c.ARW:--stats) touch c-stats; echo '{}' ;;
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
    assert!(stderr.contains("成功 3 项，失败 0 项"));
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
    let red = |item: &photo_flow::ManifestItem| {
        image::open(f.root.join(item.before_thumb.as_ref().unwrap()))
            .unwrap()
            .to_rgb8()
            .get_pixel(0, 0)[0]
    };
    assert!(red(&items[0]) < 10);
    assert!(red(&items[2]) > 240);
    assert_eq!(fs::read(old.join("sentinel.jpg")).unwrap(), b"old");
    let job = |name| {
        let path = fs::read_to_string(f.dir.path().join(name)).unwrap();
        PathBuf::from(path.trim_end())
    };
    let (a, b) = (job("a-job"), job("b-job"));
    assert_ne!(a, b);
    assert_eq!(a.parent(), b.parent());
    let scratch = a.parent().unwrap();
    assert_ne!(scratch, f.root.join(".tmp"));
    assert!(!scratch.exists());
}

#[test]
fn manifest_failure_and_retry_clean_only_the_current_run() {
    let f = Fixture::new();
    fs::write(f.dir.path().join("rundata/picked/a.ARW"), b"fake raw").unwrap();
    let interrupted = f.root.join(".photo-flow-1234567890abcdef/before-0001");
    fs::create_dir_all(&interrupted).unwrap();
    fs::write(interrupted.join("sentinel"), b"untouched").unwrap();
    let script = f.dir.path().join("photo-develop");
    fs::write(
        &script,
        r#"#!/bin/sh
set -eu
if [ "$2" = -o ]; then
    dirname "$3" >> scratch-dirs
    cp rundata/picked/a.jpg "$3/developed.jpg"
    echo "$3/developed.jpg"
elif [ ! -f retry ]; then
    mkdir rundata/flow/manifest.json
fi
"#,
    )
    .unwrap();
    fs::set_permissions(script, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(
        f.run_with_code(&["--raw"], 2)
            .contains("替换 manifest 失败")
    );
    fs::remove_dir(f.root.join(MANIFEST_FILE)).unwrap();
    fs::write(f.dir.path().join("retry"), b"").unwrap();
    f.run(&["--raw"]);
    let scratch = fs::read_to_string(f.dir.path().join("scratch-dirs")).unwrap();
    let dirs: Vec<_> = scratch.lines().map(PathBuf::from).collect();
    assert_eq!(dirs.len(), 2);
    assert_ne!(dirs[0], dirs[1]);
    assert!(dirs.iter().all(|path| !path.exists()));
    assert_eq!(
        fs::read(interrupted.join("sentinel")).unwrap(),
        b"untouched"
    );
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

#[test]
fn preview_before_uses_retouch_pixels_without_develop_or_stats_and_reuses() {
    let f = Fixture::new();
    let picked = f.dir.path().join("rundata/picked");
    fs::rename(picked.join("a.jpg"), f.dir.path().join("before.jpg")).unwrap();
    fs::write(picked.join("a.ARW"), b"preview source").unwrap();
    image::RgbImage::from_pixel(8, 8, image::Rgb([255, 0, 0]))
        .save(f.dir.path().join("after.jpg"))
        .unwrap();
    fs::write(f.dir.path().join("photo-retouch"), r#"#!/bin/sh
set -eu
mkdir -p "$3"
cp after.jpg "$3/result.jpg"
echo '{}' > "$3/result.json"
if [ -n "${PHOTO_FLOW_BEFORE_DIR:-}" ]; then
    cp before.jpg "$PHOTO_FLOW_BEFORE_DIR/result.jpg"
fi
printf '{"source":"rundata/picked/a.ARW","pixel_source":"embedded_preview","target":"%s/result.jpg","status":"ok"}\n' "$3" > "$6"
"#).unwrap();
    f.run(&[]);
    let item = &f.manifest().items[0];
    assert!(item.raw_stats.is_none());
    let before = f.root.join(item.before_thumb.as_ref().unwrap());
    assert_eq!(
        fs::read(before).unwrap(),
        fs::read(f.dir.path().join("before.jpg")).unwrap()
    );
    let after = image::open(f.root.join(item.after_thumb.as_ref().unwrap()))
        .unwrap()
        .to_rgb8();
    assert!(after.get_pixel(0, 0)[0] > 240);
    let path = f.root.join(MANIFEST_FILE);
    let data = fs::read(&path).unwrap();
    let json: serde_json::Value = serde_json::from_slice(&data).unwrap();
    assert_eq!(json["items"][0]["pixel_source"], "embedded_preview");
    fs::remove_file(f.dir.path().join("photo-retouch")).unwrap();
    assert!(f.run(&[]).contains("跳过 1 组，本次新增 0 项"));
    assert_eq!(fs::read(path).unwrap(), data);
    assert!(!f.root.read_dir().unwrap().any(|e| {
        e.unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with(".photo-flow-")
    }));
}

#[test]
fn v1_append_keeps_extensions_and_reuses_legacy_items() {
    let f = Fixture::new();
    f.run(&[]);
    let path = f.root.join(MANIFEST_FILE);
    let mut old: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    old["project"] = serde_json::json!({"name":"kept"});
    old["items"][0]
        .as_object_mut()
        .unwrap()
        .remove("pixel_source");
    old["items"][0]["comment"] = "keep me".into();
    old["items"][0]["fingerprint"]["extra"] = 42.into();
    fs::write(&path, serde_json::to_vec(&old).unwrap()).unwrap();
    f.add_jpeg("b.jpg");
    assert!(f.run(&[]).contains("处理 1 组，跳过 1 组"));
    let new: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(new["version"], 1);
    assert_eq!(new["project"], old["project"]);
    assert_eq!(new["items"][0], old["items"][0]);
    assert!(f.run(&[]).contains("跳过 2 组，本次新增 0 项"));
}
