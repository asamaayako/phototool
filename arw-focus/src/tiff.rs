//! 极简 TIFF / EXIF / Sony MakerNote 解析：只拿这个工具需要的东西。
//! - 方向（IFD 链里的 0x0112）
//! - Sony MakerNote 0x2027 FocusLocation（full_w, full_h, x, y）
//! - IFD0 / SubIFDs / IFD1 里最大的 JPEG 预览（0x0201 / 0x0202）
//!
//! 解析按需 seek + 读取，不会把整张 ARW 读进内存；没有 FocusLocation 时的
//! `SONY DSC` 兜底扫描也是按 64 KB 分块读（最多扫前 4 MB）。

use std::collections::{HashSet, VecDeque};
use std::io::{Read, Seek, SeekFrom};

use anyhow::{Context, Result, bail};

/// Sony MakerNote 里的对焦点：坐标是全分辨率传感器空间（未旋转）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FocusLocation {
    pub full_w: u32,
    pub full_h: u32,
    pub x: u32,
    pub y: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PreviewRef {
    pub offset: usize,
    pub len: usize,
}

#[derive(Debug, Clone)]
pub struct ArwMeta {
    pub orientation: u16,
    pub focus: Option<FocusLocation>,
    pub preview: Option<PreviewRef>,
    /// 解析元数据期间实际从文件读出的字节数（不含后面单独读取的预览）。
    pub bytes_read: u64,
}

/// 按偏移随机读取的小封装：只读需要的区间，并记录读了多少字节。
struct Src<R> {
    inner: R,
    len: u64,
    bytes_read: u64,
}

impl<R: Read + Seek> Src<R> {
    fn new(mut inner: R) -> Result<Self> {
        let len = inner.seek(SeekFrom::End(0)).context("无法获取文件长度")?;
        Ok(Self {
            inner,
            len,
            bytes_read: 0,
        })
    }

    fn read_into(&mut self, off: usize, buf: &mut [u8]) -> Option<()> {
        let end = off.checked_add(buf.len())?;
        if end as u64 > self.len {
            return None;
        }
        self.inner.seek(SeekFrom::Start(off as u64)).ok()?;
        self.inner.read_exact(buf).ok()?;
        self.bytes_read += buf.len() as u64;
        Some(())
    }

    fn read_at(&mut self, off: usize, len: usize) -> Option<Vec<u8>> {
        let mut buf = vec![0u8; len];
        self.read_into(off, &mut buf)?;
        Some(buf)
    }

    fn u16(&mut self, off: usize, le: bool) -> Option<u16> {
        let mut b = [0u8; 2];
        self.read_into(off, &mut b)?;
        Some(if le {
            u16::from_le_bytes(b)
        } else {
            u16::from_be_bytes(b)
        })
    }

    fn u32(&mut self, off: usize, le: bool) -> Option<u32> {
        let mut b = [0u8; 4];
        self.read_into(off, &mut b)?;
        Some(if le {
            u32::from_le_bytes(b)
        } else {
            u32::from_be_bytes(b)
        })
    }
}

struct Parser<'a, R: Read + Seek> {
    src: &'a mut Src<R>,
    le: bool,
}

#[derive(Clone, Copy)]
struct IfdEntry {
    tag: u16,
    #[allow(dead_code)] // 类型目前只做结构占位，exif 只关心 FocusLocation
    typ: u16,
    count: u32,
    raw: [u8; 4],
}

impl IfdEntry {
    fn inline_u16(&self, le: bool) -> Option<u16> {
        if le {
            Some(u16::from_le_bytes([self.raw[0], self.raw[1]]))
        } else {
            Some(u16::from_be_bytes([self.raw[0], self.raw[1]]))
        }
    }

    /// 4 字节值域按整型解释：count==1 时就是内联值，count>1 时就是外置数据偏移。
    fn as_u32(&self, le: bool) -> u32 {
        if le {
            u32::from_le_bytes(self.raw)
        } else {
            u32::from_be_bytes(self.raw)
        }
    }
}

impl<R: Read + Seek> Parser<'_, R> {
    /// 解析一个 IFD：返回 (entries, next_ifd_offset)。
    fn parse_ifd(&mut self, off: usize) -> Option<(Vec<IfdEntry>, u32)> {
        let le = self.le;
        let n = self.src.u16(off, le)? as usize;
        // 正常 ARW 的 IFD0 只有几十个条目，400 以外基本是坏数据
        if n == 0 || n > 400 {
            return None;
        }
        let table_off = off.checked_add(2)?;
        let table_len = n.checked_mul(12)?;
        let table = self.src.read_at(table_off, table_len)?;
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
        let next = self.src.u32(table_off.checked_add(table_len)?, le)?;
        Some((entries, next))
    }
}

fn bytes_le16(b: &[u8], off: usize) -> Option<u16> {
    let s = b.get(off..off + 2)?;
    Some(u16::from_le_bytes([s[0], s[1]]))
}

fn bytes_le32(b: &[u8], off: usize) -> Option<u32> {
    let s = b.get(off..off + 4)?;
    Some(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn focus_from_values(v: [u32; 4]) -> Option<FocusLocation> {
    let [fw, fh, x, y] = v;
    if fw == 0 || fh == 0 || fw >= 30_000 || fh >= 30_000 {
        return None;
    }
    if x == 0 || y == 0 || x >= fw || y >= fh {
        return None;
    }
    Some(FocusLocation {
        full_w: fw,
        full_h: fh,
        x,
        y,
    })
}

/// 从 `mn_start` 开始读 Sony MakerNote 的条目表，找 0x2027 FocusLocation。
/// 值偏移先按相对 TIFF 块起点（参考实现），不成立再试相对 MakerNote 起点。
/// 只读 MakerNote 的头 + 条目表（正常约 1.3 KB），不读整块 MakerNote。
fn focus_in_maker_note<R: Read + Seek>(src: &mut Src<R>, mn_start: usize) -> Option<FocusLocation> {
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

fn focus_in_exif<R: Read + Seek>(p: &mut Parser<'_, R>, exif_off: usize) -> Option<FocusLocation> {
    let le = p.le;
    let (entries, _) = p.parse_ifd(exif_off)?;
    for e in entries {
        if e.tag != 0x927C {
            continue;
        }
        let count = e.count as usize;
        if count < 16 {
            continue;
        }
        let start = e.as_u32(le) as usize;
        // 实测 ILCE-7M3 的 ARW：0x927C 的值指向 "SONY DSC " 头后 12 字节（count），
        // 也有机身直接指向头本身，两种都试。
        for cand in [start, start.saturating_sub(12)] {
            if let Some(fl) = focus_in_maker_note(p.src, cand) {
                return Some(fl);
            }
        }
    }
    None
}

/// 兜底：前 4MB 里按 64 KB 分块扫 `SONY DSC` 签名（块间保留 7 字节重叠）。
fn scan_focus<R: Read + Seek>(src: &mut Src<R>) -> Option<FocusLocation> {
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

pub fn parse_arw<R: Read + Seek>(reader: R) -> Result<ArwMeta> {
    let mut src = Src::new(reader)?;
    if src.len < 16 {
        bail!("文件太小，不是 ARW");
    }
    let mut hdr = [0u8; 8];
    src.read_into(0, &mut hdr)
        .ok_or_else(|| anyhow::anyhow!("读取 TIFF 头失败"))?;
    let le = match &hdr[0..2] {
        b"II" => true,
        b"MM" => false,
        _ => bail!("不是 TIFF 容器（没有 II/MM 头）"),
    };
    let magic = if le {
        u16::from_le_bytes([hdr[2], hdr[3]])
    } else {
        u16::from_be_bytes([hdr[2], hdr[3]])
    };
    if magic != 42 {
        bail!("TIFF magic 不是 42");
    }
    let ifd0 = if le {
        u32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]])
    } else {
        u32::from_be_bytes([hdr[4], hdr[5], hdr[6], hdr[7]])
    } as usize;

    let mut orientation = 1u16;
    let mut preview: Option<PreviewRef> = None;
    let mut exif_off: Option<usize> = None;

    let mut visited = HashSet::new();
    let mut queue = VecDeque::from([ifd0]);
    let mut p = Parser { src: &mut src, le };

    while let Some(off) = queue.pop_front() {
        if off == 0 || !visited.insert(off) {
            continue;
        }
        let Some((entries, next)) = p.parse_ifd(off) else {
            continue;
        };
        let mut jpeg_off: Option<usize> = None;
        let mut jpeg_len: Option<usize> = None;

        for e in &entries {
            match e.tag {
                0x0112 => {
                    if let Some(v) = e.inline_u16(le) {
                        if matches!(v, 1..=8) {
                            orientation = v;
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
                            if let Some(v) = p.src.u32(arr + k * 4, le) {
                                if v != 0 {
                                    queue.push_back(v as usize);
                                }
                            }
                        }
                    }
                }
                0x0201 => jpeg_off = Some(e.as_u32(le) as usize),
                0x0202 => jpeg_len = Some(e.as_u32(le) as usize),
                _ => {}
            }
        }

        if let (Some(o), Some(l)) = (jpeg_off, jpeg_len) {
            let fits = o.checked_add(l).is_some_and(|end| end as u64 <= p.src.len);
            let looks_jpeg = {
                let mut sig = [0u8; 2];
                p.src.read_into(o, &mut sig).is_some() && sig == [0xFF, 0xD8]
            };
            if l > 2048 && fits && looks_jpeg {
                if preview.is_none_or(|cur| l > cur.len) {
                    preview = Some(PreviewRef { offset: o, len: l });
                }
            }
        }

        if next != 0 {
            queue.push_back(next as usize);
        }
    }

    let focus = match exif_off {
        Some(eo) => match focus_in_exif(&mut p, eo) {
            Some(fl) => Some(fl),
            None => scan_focus(p.src),
        },
        None => scan_focus(p.src),
    };

    let bytes_read = p.src.bytes_read;
    Ok(ArwMeta {
        orientation,
        focus,
        preview,
        bytes_read,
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
    use std::io::Cursor;

    use super::*;

    fn le16(v: &mut Vec<u8>, x: u16) {
        v.extend_from_slice(&x.to_le_bytes());
    }
    fn le32(v: &mut Vec<u8>, x: u32) {
        v.extend_from_slice(&x.to_le_bytes());
    }

    /// 拼一张假的 ARW：IFD0(方向+Exif偏移+SubIFD) -> Exif(0x927C MakerNote) / SubIFD(JPEG 预览)
    fn fake_arw() -> Vec<u8> {
        // layout:
        // 0: TIFF header (8)
        // 8: IFD0
        // ...: exif ifd, sub ifd, maker note, focus values, jpeg bytes
        let mut buf = Vec::new();
        buf.extend_from_slice(b"II*\0");
        le32(&mut buf, 8);

        // 预留 IFD0 位置，先算偏移
        // IFD0: 3 entries: 0x0112 SHORT 1, 0x8769 LONG 1, 0x014A LONG 1
        let ifd0_off = 8usize;
        let ifd0_len = 2 + 3 * 12 + 4;
        let exif_off = ifd0_off + ifd0_len;
        let exif_len = 2 + 1 * 12 + 4;
        let sub_off = exif_off + exif_len;
        let sub_len = 2 + 2 * 12 + 4;
        let mn_off = sub_off + sub_len;
        let mn_len = 14 + 1 * 12;
        let vals_off = mn_off + mn_len;
        let jpeg_off = vals_off + 8;
        let jpeg: Vec<u8> = {
            let mut j = vec![0xFF, 0xD8];
            j.extend(std::iter::repeat_n(0u8, 4096));
            j.extend_from_slice(&[0xFF, 0xD9]);
            j
        };

        // IFD0
        le16(&mut buf, 3);
        le16(&mut buf, 0x0112);
        le16(&mut buf, 3);
        le32(&mut buf, 1);
        le16(&mut buf, 6);
        le16(&mut buf, 0);
        le16(&mut buf, 0x8769);
        le16(&mut buf, 4);
        le32(&mut buf, 1);
        le32(&mut buf, exif_off as u32);
        le16(&mut buf, 0x014A);
        le16(&mut buf, 4);
        le32(&mut buf, 1);
        le32(&mut buf, sub_off as u32);
        le32(&mut buf, 0);

        // Exif IFD
        le16(&mut buf, 1);
        le16(&mut buf, 0x927C);
        le16(&mut buf, 7);
        le32(&mut buf, mn_len as u32);
        le32(&mut buf, mn_off as u32);
        le32(&mut buf, 0);

        // SubIFD：JPEGInterchangeFormat / Length
        le16(&mut buf, 2);
        le16(&mut buf, 0x0201);
        le16(&mut buf, 4);
        le32(&mut buf, 1);
        le32(&mut buf, jpeg_off as u32);
        le16(&mut buf, 0x0202);
        le16(&mut buf, 4);
        le32(&mut buf, 1);
        le32(&mut buf, jpeg.len() as u32);
        le32(&mut buf, 0);

        // Sony MakerNote
        buf.extend_from_slice(b"SONY DSC");
        buf.extend_from_slice(&[0u8; 4]);
        le16(&mut buf, 1); // entry count @12
        le16(&mut buf, 0x2027);
        le16(&mut buf, 3);
        le32(&mut buf, 4);
        le32(&mut buf, vals_off as u32);

        // FocusLocation values（相对 TIFF 起点）
        le16(&mut buf, 6000);
        le16(&mut buf, 4000);
        le16(&mut buf, 1234);
        le16(&mut buf, 2345);

        assert_eq!(buf.len(), jpeg_off);
        buf.extend_from_slice(&jpeg);
        buf
    }

    #[test]
    fn parses_focus_orientation_preview() {
        let data = fake_arw();
        let meta = parse_arw(Cursor::new(data.as_slice())).unwrap();
        assert_eq!(meta.orientation, 6);
        assert_eq!(
            meta.focus,
            Some(FocusLocation {
                full_w: 6000,
                full_h: 4000,
                x: 1234,
                y: 2345
            })
        );
        let pv = meta.preview.unwrap();
        assert_eq!(&data[pv.offset..pv.offset + 2], &[0xFF, 0xD8]);
        assert_eq!(pv.len, 4100);
        // 只读了元数据所需的几百字节，不是整文件
        assert!(meta.bytes_read < 1024, "bytes_read = {}", meta.bytes_read);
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
