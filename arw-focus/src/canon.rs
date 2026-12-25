//! Canon CR2 / CR3：CR2 走 TIFF + MakerNote，CR3 走 ISOBMFF 盒读 CMT 块。
//! 对焦信息读 AFInfo2/AFInfo3（0x0026 / 0x003C）的合焦框。

use std::collections::HashSet;
use std::io::{Read, Seek};

use anyhow::{Result, bail};

use crate::raw::{FocusArea, PreviewRef, RawMeta, Source};
use crate::tiff::{IfdEntry, TiffParser, read_tiff_header_at, scan_tiff};

/// 解析 Canon AFInfo2/AFInfo3（MakerNote 里的 0x0026 / 0x003C），返回合焦框。
/// 只接受布局自洽的数据：R50 等 CR3 里会混入长得很像 AFInfo 的垃圾块。
fn canon_af_areas<R: Read + Seek>(
    p: &mut TiffParser<'_, R>,
    entry: &IfdEntry,
) -> Option<Vec<FocusArea>> {
    let le = p.le;
    let n_shorts = match entry.typ {
        3 => entry.count as usize,
        7 if entry.count % 2 == 0 => entry.count as usize / 2,
        _ => return None,
    };
    if !(8..=200_000).contains(&n_shorts) {
        return None;
    }
    let value_off = entry.as_u32(le) as usize;
    let value_abs = p.base.checked_add(value_off)?;
    let bytes = p.src.read_at(value_abs, n_shorts.checked_mul(2)?)?;
    let u16_at = |i: usize| -> u16 {
        let s = &bytes[i * 2..i * 2 + 2];
        if le {
            u16::from_le_bytes([s[0], s[1]])
        } else {
            u16::from_be_bytes([s[0], s[1]])
        }
    };
    let i16_at = |i: usize| -> i16 {
        let s = &bytes[i * 2..i * 2 + 2];
        if le {
            i16::from_le_bytes([s[0], s[1]])
        } else {
            i16::from_be_bytes([s[0], s[1]])
        }
    };

    let af_info_size = u16_at(0) as usize;
    if af_info_size < 16 || af_info_size > n_shorts * 2 {
        return None;
    }
    let num_raw = i16_at(2);
    let valid_raw = i16_at(3);
    if num_raw <= 0 || num_raw > 4096 || valid_raw < 0 || valid_raw > num_raw {
        return None;
    }
    let num = num_raw as usize;
    let af_w = i16_at(6);
    let af_h = i16_at(7);
    if af_w <= 0 || af_h <= 0 {
        return None;
    }
    let arrays_end = 8usize.checked_add(num.checked_mul(4)?)?;
    let mask_words = num.checked_add(15)? / 16;
    let mask_end = arrays_end.checked_add(mask_words)?;
    if mask_end > n_shorts {
        return None;
    }

    let widths = |k: usize| i16_at(8 + k);
    let heights = |k: usize| i16_at(8 + num + k);
    let xs = |k: usize| i16_at(8 + num * 2 + k) as f32;
    let ys = |k: usize| i16_at(8 + num * 3 + k) as f32;

    let mut in_focus = HashSet::new();
    for k in 0..num {
        let word = u16_at(arrays_end + k / 16);
        if (word >> (k % 16)) & 1 == 1 {
            in_focus.insert(k);
        }
    }
    let primary_idx = i16_at(n_shorts - 1);
    if primary_idx >= 0 && (primary_idx as usize) < num {
        in_focus.insert(primary_idx as usize);
    }

    let af_w_f = af_w as f32;
    let af_h_f = af_h as f32;
    let mut areas = Vec::new();
    for k in 0..num {
        if !in_focus.contains(&k) {
            continue;
        }
        let w = widths(k);
        let h = heights(k);
        let bw = if w > 0 { w as f32 } else { 262.0 };
        let bh = if h > 0 { h as f32 } else { 262.0 };
        areas.push(FocusArea {
            full_w: af_w as u32,
            full_h: af_h as u32,
            cx: af_w_f / 2.0 + xs(k),
            cy: af_h_f / 2.0 - ys(k),
            w: bw,
            h: bh,
        });
    }
    Some(areas)
}

/// 从 TIFF 的 IFD0 出发找 Canon AF：CR3 的 CMT3 直接在 IFD0；
/// CR2 走 IFD0/ExifIFD 的 0x927C MakerNote，MakerNote 里再找 0x0026/0x003C。
fn canon_af_in_tiff<R: Read + Seek>(
    p: &mut TiffParser<'_, R>,
    ifd0: usize,
) -> Option<Vec<FocusArea>> {
    let le = p.le;
    let (entries, _) = p.parse_ifd(ifd0)?;
    if let Some(entry) = entries
        .iter()
        .find(|e| e.tag == 0x0026 || e.tag == 0x003C)
        .copied()
    {
        if let Some(areas) = canon_af_areas(p, &entry) {
            return Some(areas);
        }
    }

    let mut makernote = entries
        .iter()
        .find(|e| e.tag == 0x927C)
        .map(|e| e.as_u32(le) as usize);
    if makernote.is_none() {
        let exif_off = entries
            .iter()
            .find(|e| e.tag == 0x8769)
            .map(|e| e.as_u32(le) as usize);
        if let Some(exif_off) = exif_off {
            if let Some((exif_entries, _)) = p.parse_ifd(exif_off) {
                makernote = exif_entries
                    .iter()
                    .find(|e| e.tag == 0x927C)
                    .map(|e| e.as_u32(le) as usize);
            }
        }
    }
    let makernote = makernote?;
    let (mn_entries, _) = p.parse_ifd(makernote)?;
    let entry = mn_entries
        .iter()
        .find(|e| e.tag == 0x0026 || e.tag == 0x003C)
        .copied()?;
    canon_af_areas(p, &entry)
}

#[derive(Clone, Copy)]
struct IsoBox {
    typ: [u8; 4],
    payload: usize,
    len: usize,
    end: usize,
}

fn read_iso_box<R: Read + Seek>(src: &mut Source<R>, pos: usize, end: usize) -> Option<IsoBox> {
    let file_end = src.len as usize;
    let min_end = pos.checked_add(8)?;
    if min_end > end || min_end > file_end {
        return None;
    }
    let size32 = src.u32(pos, false)? as u64;
    let typ_vec = src.read_at(pos + 4, 4)?;
    let mut typ = [0u8; 4];
    typ.copy_from_slice(&typ_vec);
    let mut hlen = 8usize;
    let size = if size32 == 1 {
        if pos.checked_add(16)? > end || pos.checked_add(16)? > file_end {
            return None;
        }
        hlen = 16;
        src.u64(pos + 8, false)?
    } else if size32 == 0 {
        end.checked_sub(pos)? as u64
    } else {
        size32
    };
    if size < hlen as u64 {
        return None;
    }
    let size = usize::try_from(size).ok()?;
    let box_end = pos.checked_add(size)?;
    if box_end > end || box_end > file_end {
        return None;
    }
    let payload = pos.checked_add(hlen)?;
    Some(IsoBox {
        typ,
        payload,
        len: box_end.checked_sub(payload)?,
        end: box_end,
    })
}

fn orientation_in_tiff<R: Read + Seek>(src: &mut Source<R>, base: usize) -> Option<u16> {
    let (le, ifd0) = read_tiff_header_at(src, base)?;
    let mut p = TiffParser { src, le, base };
    let (entries, _) = p.parse_ifd(ifd0)?;
    entries
        .iter()
        .find(|e| e.tag == 0x0112)
        .and_then(|e| e.inline_u16(le))
        .filter(|v| matches!(v, 1..=8))
}

/// CR3：ISOBMFF 盒走读。方向取 moov→uuid→CMT1，AF 取 CMT3，
/// 预览取顶层预览 uuid 里的 PRVW（payload +12 是 JPEG 长度，+16 开始是 JPEG）。
pub(crate) fn parse_cr3<R: Read + Seek>(mut src: Source<R>) -> Result<RawMeta> {
    let file_end = src.len as usize;
    let mut orientation: Option<u16> = None;
    let mut preview: Option<PreviewRef> = None;
    let mut focus: Vec<FocusArea> = Vec::new();

    let mut pos = 0usize;
    while pos.checked_add(8).is_some_and(|p| p <= file_end) {
        let Some(box_) = read_iso_box(&mut src, pos, file_end) else {
            bail!("CR3 盒结构损坏（偏移 {pos}）");
        };
        if &box_.typ == b"moov" {
            let mut p2 = box_.payload;
            while p2.checked_add(8).is_some_and(|p| p <= box_.end) {
                let Some(uuid_box) = read_iso_box(&mut src, p2, box_.end) else {
                    break;
                };
                if &uuid_box.typ == b"uuid" {
                    let mut p3 = uuid_box.payload.saturating_add(16);
                    while p3.checked_add(8).is_some_and(|p| p <= uuid_box.end) {
                        let Some(cmt) = read_iso_box(&mut src, p3, uuid_box.end) else {
                            break;
                        };
                        if &cmt.typ == b"CMT1" && orientation.is_none() {
                            if let Some(v) = orientation_in_tiff(&mut src, cmt.payload) {
                                orientation = Some(v);
                            }
                        }
                        if &cmt.typ == b"CMT3" && focus.is_empty() {
                            if let Some((le, ifd0)) = read_tiff_header_at(&mut src, cmt.payload) {
                                let mut cp = TiffParser {
                                    src: &mut src,
                                    le,
                                    base: cmt.payload,
                                };
                                if let Some(areas) = canon_af_in_tiff(&mut cp, ifd0) {
                                    focus = areas;
                                }
                            }
                        }
                        p3 = cmt.end;
                    }
                }
                p2 = uuid_box.end;
            }
        } else if &box_.typ == b"uuid" {
            let probe_len = box_.len.min(4096);
            if let Some(probe) = src.read_at(box_.payload, probe_len) {
                if let Some(k) = probe.windows(4).position(|w| w == b"PRVW") {
                    if k >= 4 {
                        let bsize = u32::from_be_bytes([
                            probe[k - 4],
                            probe[k - 3],
                            probe[k - 2],
                            probe[k - 1],
                        ]) as usize;
                        let head_off = box_.payload.checked_add(k + 4);
                        let mut head = [0u8; 16];
                        if bsize >= 24
                            && head_off.is_some_and(|o| src.read_into(o, &mut head).is_some())
                        {
                            let jsize = u32::from_be_bytes([head[12], head[13], head[14], head[15]])
                                as usize;
                            if jsize > 1024 && jsize <= bsize - 24 && jsize <= 32 * 1024 * 1024 {
                                let jpeg_off =
                                    box_.payload.checked_add(k).and_then(|o| o.checked_add(20));
                                let fits = jpeg_off
                                    .and_then(|o| o.checked_add(jsize))
                                    .is_some_and(|end| end <= file_end);
                                if let Some(jpeg_off) = jpeg_off {
                                    let mut sig = [0u8; 2];
                                    if fits
                                        && src.read_into(jpeg_off, &mut sig).is_some()
                                        && sig == [0xFF, 0xD8]
                                        && preview.is_none_or(|cur| jsize > cur.len)
                                    {
                                        preview = Some(PreviewRef {
                                            offset: jpeg_off,
                                            len: jsize,
                                        });
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        pos = box_.end;
    }

    let bytes_read = src.bytes_read;
    Ok(RawMeta {
        orientation: orientation.unwrap_or(1),
        focus,
        preview,
        bytes_read,
    })
}

pub(crate) fn parse_cr2<R: Read + Seek>(mut src: Source<R>) -> Result<RawMeta> {
    let info = scan_tiff(&mut src, 0)?;
    let focus = {
        let mut p = TiffParser {
            src: &mut src,
            le: info.le,
            base: 0,
        };
        canon_af_in_tiff(&mut p, info.ifd0).unwrap_or_default()
    };
    let bytes_read = src.bytes_read;
    Ok(RawMeta {
        orientation: info.orientation,
        focus,
        preview: info.preview,
        bytes_read,
    })
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    fn le16(v: &mut Vec<u8>, x: u16) {
        v.extend_from_slice(&x.to_le_bytes());
    }
    fn le32(v: &mut Vec<u8>, x: u32) {
        v.extend_from_slice(&x.to_le_bytes());
    }

    #[test]
    fn parses_afinfo2_mask_and_primary() {
        let n_shorts = 19usize;
        let mut buf = Vec::new();
        buf.extend_from_slice(b"II*\0");
        le32(&mut buf, 8);

        // IFD0：一个 0x0026（AFInfo2）条目
        le16(&mut buf, 1);
        le16(&mut buf, 0x0026);
        le16(&mut buf, 7); // UNDEFINED，按字节计数
        le32(&mut buf, (n_shorts * 2) as u32);
        le32(&mut buf, 26);
        le32(&mut buf, 0);
        assert_eq!(buf.len(), 26);

        let mut s = vec![0u16; n_shorts];
        s[0] = (n_shorts * 2) as u16; // AFInfoSize
        s[1] = 2; // AFAreaMode
        s[2] = 2; // NumAFPoints
        s[3] = 2; // ValidAFPoints
        s[4] = 6000;
        s[5] = 4000;
        s[6] = 6000;
        s[7] = 4000;
        s[8] = 100; // widths[0]
        s[9] = 100; // widths[1]
        s[10] = 100; // heights[0]
        s[11] = 100; // heights[1]
        s[12] = 0; // xs[0]
        s[13] = 100; // xs[1]
        s[14] = 0; // ys[0]
        s[15] = 100; // ys[1]
        s[16] = 0b01; // in-focus mask：点 0
        s[17] = 0b11; // selected mask
        s[18] = 1; // primary：点 1
        for v in s {
            le16(&mut buf, v);
        }

        let mut src = Source::new(Cursor::new(buf.as_slice())).unwrap();
        let mut p = TiffParser {
            src: &mut src,
            le: true,
            base: 0,
        };
        let areas = canon_af_in_tiff(&mut p, 8).unwrap();
        assert_eq!(areas.len(), 2);
        assert_eq!(
            areas[0],
            FocusArea {
                full_w: 6000,
                full_h: 4000,
                cx: 3000.0,
                cy: 2000.0,
                w: 100.0,
                h: 100.0,
            }
        );
        assert_eq!(
            areas[1],
            FocusArea {
                full_w: 6000,
                full_h: 4000,
                cx: 3100.0,
                cy: 1900.0,
                w: 100.0,
                h: 100.0,
            }
        );
    }
}
