//! TIFF/IFD 公共解析层：ARW、CR2 与 CR3 的 CMT 块共用。
//! 只负责按需读取 IFD 里的通用信息，不包含具体品牌的 AF 格式。

use std::collections::{HashSet, VecDeque};
use std::io::{Read, Seek};

use anyhow::Result;

use crate::raw::{PreviewRef, Source};

#[derive(Clone, Copy)]
pub(crate) struct IfdEntry {
    pub(crate) tag: u16,
    pub(crate) typ: u16,
    pub(crate) count: u32,
    pub(crate) raw: [u8; 4],
}

impl IfdEntry {
    pub(crate) fn inline_u16(&self, le: bool) -> Option<u16> {
        if le {
            Some(u16::from_le_bytes([self.raw[0], self.raw[1]]))
        } else {
            Some(u16::from_be_bytes([self.raw[0], self.raw[1]]))
        }
    }

    /// 4 字节值域按整型解释：count==1 时就是内联值，count>1 时就是外置数据偏移。
    pub(crate) fn as_u32(&self, le: bool) -> u32 {
        if le {
            u32::from_le_bytes(self.raw)
        } else {
            u32::from_be_bytes(self.raw)
        }
    }
}

pub(crate) struct TiffParser<'a, R: Read + Seek> {
    pub(crate) src: &'a mut Source<R>,
    pub(crate) le: bool,
    /// TIFF 块在文件里的起点；ARW/CR2 为 0，CR3 的 CMT 块为盒 payload 的偏移。
    pub(crate) base: usize,
}

impl<R: Read + Seek> TiffParser<'_, R> {
    /// 解析一个 IFD：返回 (entries, next_ifd_offset)。
    pub(crate) fn parse_ifd(&mut self, off: usize) -> Option<(Vec<IfdEntry>, u32)> {
        let le = self.le;
        let base = self.base;
        let abs_off = base.checked_add(off)?;
        let n = self.src.u16(abs_off, le)? as usize;
        // 正常 RAW 的 IFD0 只有几十个条目，400 以外基本是坏数据
        if n == 0 || n > 400 {
            return None;
        }
        let table_off = off.checked_add(2)?;
        let table_len = n.checked_mul(12)?;
        let table = self.src.read_at(base.checked_add(table_off)?, table_len)?;
        let mut entries = Vec::with_capacity(n);
        for i in 0..n {
            let b = table.get(i * 12..i * 12 + 12)?;
            let r16 = |i: usize| -> u16 {
                let x = [b[i], b[i + 1]];
                if le {
                    u16::from_le_bytes(x)
                } else {
                    u16::from_be_bytes(x)
                }
            };
            let r32 = |i: usize| -> u32 {
                let x = [b[i], b[i + 1], b[i + 2], b[i + 3]];
                if le {
                    u32::from_le_bytes(x)
                } else {
                    u32::from_be_bytes(x)
                }
            };
            entries.push(IfdEntry {
                tag: r16(0),
                typ: r16(2),
                count: r32(4),
                raw: [b[8], b[9], b[10], b[11]],
            });
        }
        let next = self
            .src
            .u32(base.checked_add(table_off.checked_add(table_len)?)?, le)?;
        Some((entries, next))
    }
}

pub(crate) fn read_tiff_header_at<R: Read + Seek>(
    src: &mut Source<R>,
    base: usize,
) -> Option<(bool, usize)> {
    if base.checked_add(8)? > src.len as usize {
        return None;
    }
    let mut h = [0u8; 8];
    src.read_into(base, &mut h)?;
    let le = match &h[0..2] {
        b"II" => true,
        b"MM" => false,
        _ => return None,
    };
    let magic = if le {
        u16::from_le_bytes([h[2], h[3]])
    } else {
        u16::from_be_bytes([h[2], h[3]])
    };
    if magic != 42 {
        return None;
    }
    let ifd0 = if le {
        u32::from_le_bytes([h[4], h[5], h[6], h[7]])
    } else {
        u32::from_be_bytes([h[4], h[5], h[6], h[7]])
    } as usize;
    Some((le, ifd0))
}

pub(crate) struct TiffScan {
    pub(crate) le: bool,
    pub(crate) ifd0: usize,
    pub(crate) orientation: u16,
    pub(crate) preview: Option<PreviewRef>,
    /// 0x927C MakerNote 的相对 TIFF 块偏移。
    pub(crate) maker_note_off: Option<usize>,
}

/// 公共 TIFF 扫描：方向、预览、IFD0 与 SubIFDs，并找到 MakerNote 的位置。
/// 具体品牌再决定怎么读 MakerNote。
pub(crate) fn scan_tiff<R: Read + Seek>(src: &mut Source<R>, base: usize) -> Result<TiffScan> {
    let (le, ifd0) =
        read_tiff_header_at(src, base).ok_or_else(|| anyhow::anyhow!("TIFF 头损坏"))?;

    let mut orientation: Option<u16> = None;
    let mut preview: Option<PreviewRef> = None;
    let mut maker_note_off: Option<usize> = None;
    let mut exif_off: Option<usize> = None;

    let mut visited = HashSet::new();
    let mut queue = VecDeque::from([ifd0]);
    let mut p = TiffParser { src, le, base };

    while let Some(off) = queue.pop_front() {
        if off == 0 || !visited.insert(off) {
            continue;
        }
        let Some((entries, next)) = p.parse_ifd(off) else {
            continue;
        };
        let mut jpeg_off: Option<usize> = None;
        let mut jpeg_len: Option<usize> = None;
        let mut strip_off: Option<usize> = None;
        let mut strip_len: Option<usize> = None;

        for e in &entries {
            match e.tag {
                0x0112 => {
                    if orientation.is_none() {
                        if let Some(v) = e.inline_u16(le) {
                            if matches!(v, 1..=8) {
                                orientation = Some(v);
                            }
                        }
                    }
                }
                0x8769 => {
                    let v = e.as_u32(le) as usize;
                    if v != 0 {
                        exif_off.get_or_insert(v);
                    }
                }
                0x014A => {
                    let count = e.count as usize;
                    if count == 1 {
                        let v = e.as_u32(le) as usize;
                        if v != 0 {
                            queue.push_back(v);
                        }
                    } else if count > 1 {
                        let arr = e.as_u32(le) as usize;
                        for k in 0..count.min(8) {
                            let rel = arr.checked_add(k * 4);
                            let abs = rel.and_then(|a| p.base.checked_add(a));
                            if let Some(v) = abs.and_then(|a| p.src.u32(a, le)) {
                                if v != 0 {
                                    queue.push_back(v as usize);
                                }
                            }
                        }
                    }
                }
                0x0201 => jpeg_off = Some(e.as_u32(le) as usize),
                0x0202 => jpeg_len = Some(e.as_u32(le) as usize),
                // CR2 的全尺寸 JPEG 预览只认 IFD0 的 StripOffsets / StripByteCounts。
                // 后续 IFD 链里同样有 0x0111/0x0117，但可能指向无损压缩的 raw 数据，
                // 不能当作可解码的 JPEG 预览来用。
                0x0111 if e.count == 1 && off == ifd0 => strip_off = Some(e.as_u32(le) as usize),
                0x0117 if e.count == 1 && off == ifd0 => strip_len = Some(e.as_u32(le) as usize),
                0x927C if e.count >= 16 => {
                    maker_note_off.get_or_insert(e.as_u32(le) as usize);
                }
                _ => {}
            }
        }

        for (off, len) in [(jpeg_off, jpeg_len), (strip_off, strip_len)] {
            let (Some(o), Some(l)) = (off, len) else {
                continue;
            };
            let Some(abs_o) = base.checked_add(o) else {
                continue;
            };
            let fits = abs_o
                .checked_add(l)
                .is_some_and(|end| end as u64 <= p.src.len);
            let looks_jpeg = {
                let mut sig = [0u8; 2];
                p.src.read_into(abs_o, &mut sig).is_some() && sig == [0xFF, 0xD8]
            };
            if l > 2048 && fits && looks_jpeg {
                if preview.is_none_or(|cur| l > cur.len) {
                    preview = Some(PreviewRef {
                        offset: abs_o,
                        len: l,
                    });
                }
            }
        }

        if next != 0 {
            queue.push_back(next as usize);
        }
    }

    // MakerNote 也可能在独立的 Exif IFD 里，扫描结束后再检查一次。
    if maker_note_off.is_none() {
        if let Some(eo) = exif_off {
            if let Some((entries, _)) = p.parse_ifd(eo) {
                maker_note_off = entries
                    .iter()
                    .find(|e| e.tag == 0x927C && e.count >= 16)
                    .map(|e| e.as_u32(le) as usize);
            }
        }
    }

    Ok(TiffScan {
        le,
        ifd0,
        orientation: orientation.unwrap_or(1),
        preview,
        maker_note_off,
    })
}

/// 传感器归一化坐标 -> 显示归一化坐标（与参考实现 `_rotate_norm` 一致）。
pub fn orient_norm(nx: f32, ny: f32, orientation: u16) -> (f32, f32) {
    match orientation {
        2 => (1.0 - nx, ny),
        3 => (1.0 - nx, 1.0 - ny),
        4 => (nx, 1.0 - ny),
        5 => (ny, nx),
        6 => (1.0 - ny, nx),
        7 => (1.0 - ny, 1.0 - nx),
        8 => (ny, 1.0 - nx),
        _ => (nx, ny),
    }
}

/// 这个方向会不会交换宽高（5~8 是 90° 类旋转）。
#[allow(dead_code)]
pub fn swaps_dims(orientation: u16) -> bool {
    matches!(orientation, 5 | 6 | 7 | 8)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cr2_preview_uses_ifd0_strip_not_later_raw() {
        use std::io::Cursor;

        let mut buf = vec![0u8; 8];
        buf[0..2].copy_from_slice(b"II");
        buf[2..4].copy_from_slice(&42u16.to_le_bytes());
        buf[4..8].copy_from_slice(&8u32.to_le_bytes());

        let ifd0_off = 8usize;
        let ifd0_len = 2 + 2 * 12 + 4;
        let ifd1_off = ifd0_off + ifd0_len;
        let ifd1_len = 2 + 2 * 12 + 4;
        let preview_off = ifd1_off + ifd1_len;
        let preview_len = 4096usize;
        let raw_off = preview_off + preview_len;
        let raw_len = 8192usize;

        // IFD0：小一些的 JPEG 预览。
        buf.extend_from_slice(&2u16.to_le_bytes());
        for (tag, val) in [
            (0x0111u16, preview_off as u32),
            (0x0117, preview_len as u32),
        ] {
            buf.extend_from_slice(&tag.to_le_bytes());
            buf.extend_from_slice(&4u16.to_le_bytes());
            buf.extend_from_slice(&1u32.to_le_bytes());
            buf.extend_from_slice(&val.to_le_bytes());
        }
        buf.extend_from_slice(&(ifd1_off as u32).to_le_bytes());

        // IFD1：更大、也以 FFD8 开头的 raw，不能被当成预览。
        buf.extend_from_slice(&2u16.to_le_bytes());
        for (tag, val) in [(0x0111u16, raw_off as u32), (0x0117, raw_len as u32)] {
            buf.extend_from_slice(&tag.to_le_bytes());
            buf.extend_from_slice(&4u16.to_le_bytes());
            buf.extend_from_slice(&1u32.to_le_bytes());
            buf.extend_from_slice(&val.to_le_bytes());
        }
        buf.extend_from_slice(&0u32.to_le_bytes());

        buf.resize(buf.len() + preview_len, 0);
        buf[preview_off..preview_off + 2].copy_from_slice(&[0xFF, 0xD8]);
        buf.resize(buf.len() + raw_len, 0);
        buf[raw_off..raw_off + 2].copy_from_slice(&[0xFF, 0xD8]);

        let mut src = Source::new(Cursor::new(buf)).unwrap();
        let scan = scan_tiff(&mut src, 0).unwrap();
        let preview = scan.preview.expect("应找到 IFD0 预览");
        assert_eq!(preview.offset, preview_off);
        assert_eq!(preview.len, preview_len);
    }

    #[test]
    fn orient_matches_reference() {
        assert_eq!(orient_norm(0.25, 0.75, 1), (0.25, 0.75));
        assert_eq!(orient_norm(0.25, 0.75, 6), (0.25, 0.25));
        assert_eq!(orient_norm(0.25, 0.75, 8), (0.75, 0.75));
        assert_eq!(orient_norm(0.25, 0.75, 3), (0.75, 0.25));
        assert!(swaps_dims(6));
        assert!(!swaps_dims(1));
    }
}
