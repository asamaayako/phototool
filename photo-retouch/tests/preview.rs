use std::fs;
use std::path::Path;
use std::process::Command;

use image::codecs::jpeg::JpegEncoder;
use image::{Rgb, RgbImage};

fn tiff(tags: &[(u16, u16, u32, u32)]) -> Vec<u8> {
    let mut data = b"II*\0\x08\0\0\0".to_vec();
    data.extend((tags.len() as u16).to_le_bytes());
    for &(tag, kind, count, value) in tags {
        data.extend(tag.to_le_bytes());
        data.extend(kind.to_le_bytes());
        data.extend(count.to_le_bytes());
        data.extend(value.to_le_bytes());
    }
    data.extend(0u32.to_le_bytes());
    data
}

// TIFF/ARW with a clockwise-rotated preview but no developable sensor data.
fn preview_only_raw(path: &Path) {
    let image = RgbImage::from_fn(80, 48, |x, _| {
        Rgb(if x < 40 { [235, 0, 0] } else { [0, 0, 235] })
    });
    let mut jpeg = Vec::new();
    JpegEncoder::new(&mut jpeg).encode_image(&image).unwrap();
    jpeg.resize(jpeg.len().max(2049), 0);
    let mut data = tiff(&[
        (0x0112, 3, 1, 6),
        (0x0201, 4, 1, 50),
        (0x0202, 4, 1, jpeg.len() as u32),
    ]);
    data.extend(jpeg);
    fs::write(path, data).unwrap();
}

fn process(root: &Path, report: &str, options: &[&str], code: i32) -> serde_json::Value {
    let previews = root.join("previews");
    fs::create_dir_all(&previews).unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_photo-retouch"))
        .current_dir(root)
        .env("PHOTO_FLOW_BEFORE_DIR", &previews)
        .args([
            "a.ARW",
            "-o",
            "result",
            "--alpha",
            "0",
            "--beauty",
            "0",
            "--save-recipe",
            "--report-jsonl",
            report,
        ])
        .args(options)
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(code), "{result:?}");
    serde_json::from_slice(&fs::read(root.join(report)).unwrap()).unwrap()
}

#[test]
fn preview_before_matches_oriented_raw_and_raw_mode_requires_real_development() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    preview_only_raw(&root.join("a.ARW"));
    let record = process(root, "preview.jsonl", &[], 0);
    assert_eq!(record["pixel_source"], "embedded_preview");
    assert_eq!(record["source"], "a.ARW");
    let target = Path::new(record["target"].as_str().unwrap());
    for path in [
        root.join(target),
        root.join("previews").join(target.file_name().unwrap()),
    ] {
        let image = image::open(path).unwrap().to_rgb8();
        assert_eq!(image.dimensions(), (48, 80));
        assert!(image.get_pixel(20, 10)[0] > 220);
        assert!(image.get_pixel(20, 70)[2] > 220);
    }
    let failed = process(root, "raw.jsonl", &["--raw"], 1);
    assert_eq!(failed["status"], "error");
    assert!(
        failed["error"]
            .as_str()
            .unwrap()
            .contains("真实显影 RAW 失败")
    );
    RgbImage::new(16, 24).save(root.join("a.JPG")).unwrap();
    let fallback = process(root, "fallback.jsonl", &["a.JPG", "--raw"], 0);
    assert_eq!(fallback["source"], "a.JPG");
    assert_eq!(fallback["pixel_source"], "jpeg");
    assert!(fallback["recipe"]["develop"].is_object());
}

#[test]
fn preview_before_raw_mode_develops_bayer_pixels_over_sibling_jpeg() {
    // Synthetic uncompressed DNG, using a CLI-supported suffix. No preview.
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut data = tiff(&[
        (256, 4, 1, 80),
        (257, 4, 1, 48),
        (258, 3, 1, 16),
        (259, 3, 1, 1),
        (262, 3, 1, 32803), // uncompressed CFA
        (273, 4, 1, 512),
        (274, 3, 1, 6), // strip offset, orientation
        (277, 3, 1, 1),
        (278, 4, 1, 48),
        (279, 4, 1, 80 * 48 * 2),
        (284, 3, 1, 1),
        (33421, 3, 2, 0x20002),
        (33422, 1, 4, 0x02010100), // RGGB
        (50706, 1, 4, 0x0401),
        (50714, 3, 1, 0),
        (50717, 4, 1, 65535),
        (50721, 10, 9, 384),
        (50728, 5, 3, 456), // ColorMatrix1, AsShotNeutral
    ]);
    data.resize(384, 0);
    for n in [1u32, 0, 0, 0, 1, 0, 0, 0, 1, 1, 1, 1] {
        data.extend(n.to_le_bytes());
        data.extend(1u32.to_le_bytes());
    }
    data.resize(512, 0);
    for _ in 0..48 {
        for x in 0..80u16 {
            data.extend((4000 + x * 500).to_le_bytes());
        }
    }
    fs::write(root.join("a.ARW"), data).unwrap();
    RgbImage::new(16, 24).save(root.join("a.JPG")).unwrap();
    let record = process(root, "raw.jsonl", &["a.JPG", "--raw"], 0);
    assert_eq!(record["pixel_source"], "developed_raw");
    assert_eq!(record["source"], "a.ARW");
    for folder in ["result", "previews"] {
        let image = image::open(root.join(folder).join("a_retouched.jpg"))
            .unwrap()
            .to_rgb8();
        assert_eq!(image.dimensions(), (48, 80));
        assert!(image.get_pixel(20, 10)[1] < image.get_pixel(20, 70)[1]);
    }
}
