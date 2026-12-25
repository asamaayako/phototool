//! Sony ARW：在 TIFF 的 MakerNote 里找 0x2027 FocusLocation。

use std::io::{Read, Seek};

use anyhow::Result;

use crate::raw::{FocusArea, RawMeta, Source};
use crate::tiff::scan_tiff;

fn bytes_le16(b: &[u8], off: usize) -> Option<u16> {
    let s = b.get(off..off + 2)?;
    Some(u16::from_le_bytes([s[0], s[1]]))
}

fn bytes_le32(b: &[u8], off: usize) -> Option<u32> {
    let s = b.get(off..off + 4)?;
    Some(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn focus_from_values(v: [u32; 4]) -> Option<FocusArea> {
    let [fw, fh, x, y] = v;
    if fw == 0 || fh == 0 || fw >= 30_000 || fh >= 30_000 {
        return None;
    }
    if x == 0 || y == 0 || x >= fw || y >= fh {
        return None;
    }
    Some(FocusArea::point(fw, fh, x, y))
}

/// 从 `mn_start` 开始读 Sony MakerNote 的条目表，找 0x2027 FocusLocation。
/// 值偏移先按相对 TIFF 块起点（参考实现），不成立再试相对 MakerNote 起点。
/// 只读 MakerNote 的头 + 条目表（正常约 1.3 KB），不读整块 MakerNote。
fn focus_in_maker_note<R: Read + Seek>(src: &mut Source<R>, mn_start: usize) -> Option<FocusArea> {
    let mut hdr = [0u8; 14];
    src.read_into(mn_start, &mut hdr)?;
    if !hdr.starts_with(b"SONY") {
        return None;
    }
    let n = bytes_le16(&hdr, 12)? as usize;
    if n == 0 || n > 4096 {
        return None;
    }
    let table_off = mn_start.checked_add(14)?;
    let table = src.read_at(table_off, n.checked_mul(12)?)?;
    for i in 0..n {
        let p = i * 12;
        let tag = bytes_le16(&table, p)?;
        let typ = bytes_le16(&table, p + 2)?;
        let cnt = bytes_le32(&table, p + 4)?;
        if tag != 0x2027 || typ != 3 || cnt != 4 {
            continue;
        }
        let vo = bytes_le32(&table, p + 8)? as usize;
        for base in [0usize, mn_start] {
            let Some(start) = base.checked_add(vo) else {
                continue;
            };
            let mut b = [0u8; 8];
            if src.read_into(start, &mut b).is_none() {
                continue;
            }
            let vals = [
                bytes_le16(&b, 0)? as u32,
                bytes_le16(&b, 2)? as u32,
                bytes_le16(&b, 4)? as u32,
                bytes_le16(&b, 6)? as u32,
            ];
            if let Some(fl) = focus_from_values(vals) {
                return Some(fl);
            }
        }
    }
    None
}

/// 兜底：前 4MB 里按 64 KB 分块扫 `SONY DSC` 签名（块间保留 7 字节重叠）。
fn scan_focus<R: Read + Seek>(src: &mut Source<R>) -> Option<FocusArea> {
    const CHUNK: usize = 64 * 1024;
    const SIG: &[u8] = b"SONY DSC";
    let limit = src.len.min(4 * 1024 * 1024) as usize;
    let mut pos = 0usize;
    let mut carry: Vec<u8> = Vec::new();
    while pos < limit {
        let take = CHUNK.min(limit - pos);
        let chunk = src.read_at(pos, take)?;
        let mut buf = carry.clone();
        buf.extend_from_slice(&chunk);
        let base = pos - carry.len();
        let mut search = 0usize;
        while let Some(rel) = buf.get(search..)?.windows(SIG.len()).position(|w| w == SIG) {
            let abs = base + search + rel;
            // 完全落在 carry 里的签名上一轮已经试过，跳过
            if abs + SIG.len() > pos {
                if let Some(fl) = focus_in_maker_note(src, abs) {
                    return Some(fl);
                }
            }
            search += rel + SIG.len();
        }
        carry = buf.split_off(buf.len().saturating_sub(SIG.len() - 1));
        pos += take;
    }
    None
}

pub(crate) fn parse_arw<R: Read + Seek>(mut src: Source<R>) -> Result<RawMeta> {
    let info = scan_tiff(&mut src, 0)?;
    let focus = info
        .maker_note_off
        .and_then(|mn| {
            [mn, mn.saturating_sub(12)]
                .into_iter()
                .find_map(|cand| focus_in_maker_note(&mut src, cand))
        })
        .or_else(|| scan_focus(&mut src));
    let bytes_read = src.bytes_read;
    Ok(RawMeta {
        orientation: info.orientation,
        focus: focus.into_iter().collect(),
        preview: info.preview,
        bytes_read,
    })
}
