//! 公共 RAW 类型、按需读取的 Source，以及格式识别与分发。

use std::io::{Read, Seek, SeekFrom};

use anyhow::{Context, Result, bail};

use crate::{canon, sony};

/// 一个对焦区域：中心 + 宽高都在传感器空间（未旋转）里。
/// 索尼 0x2027 是点，w/h 为 0；佳能 AFInfo2/AFInfo3 给出合焦框。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FocusArea {
    pub full_w: u32,
    pub full_h: u32,
    pub cx: f32,
    pub cy: f32,
    pub w: f32,
    pub h: f32,
}

impl FocusArea {
    pub fn point(full_w: u32, full_h: u32, x: u32, y: u32) -> Self {
        Self {
            full_w,
            full_h,
            cx: x as f32,
            cy: y as f32,
            w: 0.0,
            h: 0.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PreviewRef {
    pub offset: usize,
    pub len: usize,
}

#[derive(Debug, Clone)]
pub struct RawMeta {
    pub orientation: u16,
    pub focus: Vec<FocusArea>,
    pub preview: Option<PreviewRef>,
    /// 解析元数据期间实际从文件读出的字节数（不含后面单独读取的预览）。
    pub bytes_read: u64,
}

/// 按偏移随机读取的小封装：只读需要的区间，并记录读了多少字节。
pub(crate) struct Source<R> {
    inner: R,
    pub(crate) len: u64,
    pub(crate) bytes_read: u64,
}

impl<R: Read + Seek> Source<R> {
    pub(crate) fn new(mut inner: R) -> Result<Self> {
        let len = inner.seek(SeekFrom::End(0)).context("无法获取文件长度")?;
        Ok(Self {
            inner,
            len,
            bytes_read: 0,
        })
    }

    pub(crate) fn read_into(&mut self, off: usize, buf: &mut [u8]) -> Option<()> {
        let end = off.checked_add(buf.len())?;
        if end as u64 > self.len {
            return None;
        }
        self.inner.seek(SeekFrom::Start(off as u64)).ok()?;
        self.inner.read_exact(buf).ok()?;
        self.bytes_read += buf.len() as u64;
        Some(())
    }

    pub(crate) fn read_at(&mut self, off: usize, len: usize) -> Option<Vec<u8>> {
        let mut buf = vec![0u8; len];
        self.read_into(off, &mut buf)?;
        Some(buf)
    }

    pub(crate) fn u16(&mut self, off: usize, le: bool) -> Option<u16> {
        let mut b = [0u8; 2];
        self.read_into(off, &mut b)?;
        Some(if le {
            u16::from_le_bytes(b)
        } else {
            u16::from_be_bytes(b)
        })
    }

    pub(crate) fn u32(&mut self, off: usize, le: bool) -> Option<u32> {
        let mut b = [0u8; 4];
        self.read_into(off, &mut b)?;
        Some(if le {
            u32::from_le_bytes(b)
        } else {
            u32::from_be_bytes(b)
        })
    }

    pub(crate) fn u64(&mut self, off: usize, le: bool) -> Option<u64> {
        let mut b = [0u8; 8];
        self.read_into(off, &mut b)?;
        Some(if le {
            u64::from_le_bytes(b)
        } else {
            u64::from_be_bytes(b)
        })
    }
}

enum Format {
    SonyArw,
    CanonCr2,
    CanonCr3,
}

fn sniff(head: &[u8; 16]) -> Option<Format> {
    let is_tiff = matches!(&head[0..2], b"II" | b"MM") && {
        let magic = if &head[0..2] == b"II" {
            u16::from_le_bytes([head[2], head[3]])
        } else {
            u16::from_be_bytes([head[2], head[3]])
        };
        magic == 42
    };
    if is_tiff {
        return Some(if &head[8..12] == b"CR\x02\x00" {
            Format::CanonCr2
        } else {
            Format::SonyArw
        });
    }
    if &head[4..8] == b"ftyp" && &head[8..12] == b"crx " {
        return Some(Format::CanonCr3);
    }
    None
}

/// 按容器签名分发到具体品牌解析器。
pub fn parse_raw<R: Read + Seek>(reader: R) -> Result<RawMeta> {
    let mut src = Source::new(reader)?;
    if src.len < 16 {
        bail!("文件太小，不是 RAW");
    }
    let mut head = [0u8; 16];
    src.read_into(0, &mut head)
        .ok_or_else(|| anyhow::anyhow!("读取文件头失败"))?;
    match sniff(&head) {
        Some(Format::SonyArw) => sony::parse_arw(src),
        Some(Format::CanonCr2) => canon::parse_cr2(src),
        Some(Format::CanonCr3) => canon::parse_cr3(src),
        None => bail!("不是支持的 RAW 容器（需要 Sony ARW / Canon CR2 / CR3）"),
    }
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
        let mut buf = Vec::new();
        buf.extend_from_slice(b"II*\0");
        le32(&mut buf, 8);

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
        le16(&mut buf, 1);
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
    fn parses_arw_focus_orientation_preview() {
        let data = fake_arw();
        let meta = parse_raw(Cursor::new(data.as_slice())).unwrap();
        assert_eq!(meta.orientation, 6);
        assert_eq!(
            meta.focus,
            vec![FocusArea {
                full_w: 6000,
                full_h: 4000,
                cx: 1234.0,
                cy: 2345.0,
                w: 0.0,
                h: 0.0,
            }]
        );
        let pv = meta.preview.unwrap();
        assert_eq!(&data[pv.offset..pv.offset + 2], &[0xFF, 0xD8]);
        assert_eq!(pv.len, 4100);
        assert!(meta.bytes_read < 1024, "bytes_read = {}", meta.bytes_read);
    }
}
