use anyhow::{bail, ensure, Result};
use std::io::{ErrorKind, Read};

const MAX_DATA_OFFSET: usize = 64 * 1024;
const MAX_TAG_SIZE: usize = 8 * 1024 * 1024;

#[derive(Debug, PartialEq, Eq)]
pub enum Tag<'a> {
    Avcc(&'a [u8]),
    Asc(&'a [u8]),
    Video {
        dts: u32,
        cts: i32,
        key: bool,
        data: &'a [u8],
    },
    Audio {
        dts: u32,
        data: &'a [u8],
    },
}

fn read_tag_hdr<R: Read>(r: &mut R, hdr: &mut [u8; 11]) -> Result<bool> {
    let mut n = 0;
    while n < hdr.len() {
        match r.read(&mut hdr[n..]) {
            Ok(0) if n == 0 => return Ok(false),
            Ok(0) => bail!("truncated FLV tag header"),
            Ok(k) => n += k,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => return Err(e.into()),
        }
    }
    Ok(true)
}

pub fn demux<R: std::io::Read>(
    mut r: R,
    mut cb: impl FnMut(Tag<'_>) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    let mut hdr = [0u8; 9];
    r.read_exact(&mut hdr)?;
    ensure!(&hdr[0..3] == b"FLV", "invalid FLV signature");
    ensure!(hdr[3] == 1, "unsupported FLV version: {}", hdr[3]);
    ensure!(
        hdr[4] & !0x05 == 0,
        "invalid FLV header flags: {:#x}",
        hdr[4]
    );
    let data_offset = u32::from_be_bytes([hdr[5], hdr[6], hdr[7], hdr[8]]) as usize;
    ensure!(
        (9..=MAX_DATA_OFFSET).contains(&data_offset),
        "invalid FLV data offset: {data_offset}"
    );

    let mut buf = Vec::new();
    if data_offset > 9 {
        buf.resize(data_offset - 9, 0);
        r.read_exact(&mut buf)?;
    }

    let mut u32_buf = [0u8; 4];
    r.read_exact(&mut u32_buf)?;
    ensure!(
        u32::from_be_bytes(u32_buf) == 0,
        "PreviousTagSize0 must be 0"
    );

    let mut tag_hdr = [0u8; 11];
    while read_tag_hdr(&mut r, &mut tag_hdr)? {
        let b0 = tag_hdr[0];
        ensure!(b0 & 0xC0 == 0, "reserved FLV tag bits set");
        ensure!(b0 & 0x20 == 0, "encrypted/filtered FLV tag unsupported");
        let tag_type = b0 & 0x1F;
        let data_size =
            ((tag_hdr[1] as usize) << 16) | ((tag_hdr[2] as usize) << 8) | (tag_hdr[3] as usize);
        ensure!(
            data_size <= MAX_TAG_SIZE,
            "FLV tag exceeds max size: {data_size}"
        );
        let dts = ((tag_hdr[7] as u32) << 24)
            | ((tag_hdr[4] as u32) << 16)
            | ((tag_hdr[5] as u32) << 8)
            | (tag_hdr[6] as u32);
        ensure!(
            tag_hdr[8] == 0 && tag_hdr[9] == 0 && tag_hdr[10] == 0,
            "non-zero FLV stream id"
        );

        // 重用緩衝區並先驗證尾端 PreviousTagSize，避免送出半包損壞資料
        buf.resize(data_size, 0);
        r.read_exact(&mut buf)?;
        r.read_exact(&mut u32_buf)?;
        ensure!(
            u32::from_be_bytes(u32_buf) as usize == 11 + data_size,
            "FLV PreviousTagSize mismatch"
        );

        match tag_type {
            18 => {}
            9 => {
                ensure!(!buf.is_empty(), "empty video tag");
                let vb = buf[0];
                ensure!(vb & 0x80 == 0, "enhanced FLV video unsupported");
                let frame_type = vb >> 4;
                let codec_id = vb & 0x0F;
                ensure!(codec_id == 7, "unsupported video codec: {codec_id}");
                ensure!(
                    frame_type == 1 || frame_type == 2,
                    "unsupported AVC frame type: {frame_type}"
                );
                ensure!(buf.len() >= 5, "truncated AVC video tag");
                let pkt_type = buf[1];
                let raw_cts = ((buf[2] as u32) << 16) | ((buf[3] as u32) << 8) | (buf[4] as u32);
                let cts = ((raw_cts << 8) as i32) >> 8;
                let payload = &buf[5..];
                match pkt_type {
                    0 => {
                        ensure!(!payload.is_empty(), "empty avcC");
                        cb(Tag::Avcc(payload))?;
                    }
                    1 => {
                        ensure!(!payload.is_empty(), "empty AVC payload");
                        cb(Tag::Video {
                            dts,
                            cts,
                            key: frame_type == 1,
                            data: payload,
                        })?;
                    }
                    2 => ensure!(payload.is_empty(), "non-empty AVC end of sequence"),
                    _ => bail!("unknown AVC packet type: {pkt_type}"),
                }
            }
            8 => {
                ensure!(!buf.is_empty(), "empty audio tag");
                let fmt = buf[0] >> 4;
                ensure!(fmt == 10, "unsupported audio format: {fmt}");
                ensure!(buf.len() >= 2, "truncated AAC audio tag");
                let pkt_type = buf[1];
                let payload = &buf[2..];
                match pkt_type {
                    0 => {
                        ensure!(!payload.is_empty(), "empty ASC");
                        cb(Tag::Asc(payload))?;
                    }
                    1 => {
                        ensure!(!payload.is_empty(), "empty AAC payload");
                        cb(Tag::Audio { dts, data: payload })?;
                    }
                    _ => bail!("unknown AAC packet type: {pkt_type}"),
                }
            }
            _ => bail!("unknown FLV tag type: {tag_type}"),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, PartialEq, Eq)]
    enum OwnedTag {
        Avcc(Vec<u8>),
        Asc(Vec<u8>),
        Video {
            dts: u32,
            cts: i32,
            key: bool,
            data: Vec<u8>,
        },
        Audio {
            dts: u32,
            data: Vec<u8>,
        },
    }

    fn base_flv(flags: u8, off: u32) -> Vec<u8> {
        let mut v = vec![b'F', b'L', b'V', 1, flags];
        v.extend_from_slice(&off.to_be_bytes());
        if off > 9 {
            v.resize(off as usize, 0);
        }
        v.extend_from_slice(&0u32.to_be_bytes());
        v
    }

    fn push_tag(out: &mut Vec<u8>, ty: u8, dts: u32, sid: u32, body: &[u8]) {
        let sz = body.len() as u32;
        out.push(ty);
        out.extend_from_slice(&[(sz >> 16) as u8, (sz >> 8) as u8, sz as u8]);
        out.extend_from_slice(&[
            (dts >> 16) as u8,
            (dts >> 8) as u8,
            dts as u8,
            (dts >> 24) as u8,
        ]);
        out.extend_from_slice(&[(sid >> 16) as u8, (sid >> 8) as u8, sid as u8]);
        out.extend_from_slice(body);
        out.extend_from_slice(&(11 + sz).to_be_bytes());
    }

    fn collect(data: &[u8]) -> Result<Vec<OwnedTag>> {
        let mut out = Vec::new();
        demux(data, |t| {
            out.push(match t {
                Tag::Avcc(b) => OwnedTag::Avcc(b.to_vec()),
                Tag::Asc(b) => OwnedTag::Asc(b.to_vec()),
                Tag::Video {
                    dts,
                    cts,
                    key,
                    data,
                } => OwnedTag::Video {
                    dts,
                    cts,
                    key,
                    data: data.to_vec(),
                },
                Tag::Audio { dts, data } => OwnedTag::Audio {
                    dts,
                    data: data.to_vec(),
                },
            });
            Ok(())
        })?;
        Ok(out)
    }

    #[test]
    fn demux_valid_stream() {
        let mut s = base_flv(0x05, 13);
        push_tag(&mut s, 18, 0, 0, &[0x02, 0x00, 0x01, b'a']);
        push_tag(&mut s, 9, 0, 0, &[0x17, 0x00, 0, 0, 0, 1, 0x64, 0, 0x1f]);
        push_tag(&mut s, 8, 0, 0, &[0xAF, 0x00, 0x12, 0x10]);
        push_tag(
            &mut s,
            9,
            0x0102_0304,
            0,
            &[0x17, 0x01, 0x00, 0x00, 0x28, 0, 0, 0, 1, 0x65],
        );
        push_tag(
            &mut s,
            9,
            0x0102_032C,
            0,
            &[0x27, 0x01, 0xFF, 0xFF, 0xD8, 0, 0, 0, 1, 0x41],
        );
        push_tag(&mut s, 8, 40, 0, &[0xAF, 0x01, 0xDE, 0xAD]);
        push_tag(&mut s, 9, 80, 0, &[0x17, 0x02, 0, 0, 0]);

        let got = collect(&s).unwrap();
        assert_eq!(
            got,
            vec![
                OwnedTag::Avcc(vec![1, 0x64, 0, 0x1f]),
                OwnedTag::Asc(vec![0x12, 0x10]),
                OwnedTag::Video {
                    dts: 0x0102_0304,
                    cts: 40,
                    key: true,
                    data: vec![0, 0, 0, 1, 0x65]
                },
                OwnedTag::Video {
                    dts: 0x0102_032C,
                    cts: -40,
                    key: false,
                    data: vec![0, 0, 0, 1, 0x41]
                },
                OwnedTag::Audio {
                    dts: 40,
                    data: vec![0xDE, 0xAD]
                },
            ]
        );
    }

    #[test]
    fn reject_invalid_inputs() {
        // 標頭、offset、PreviousTagSize0
        assert!(collect(b"BAD\x01\x05\0\0\0\x09\0\0\0\0").is_err());
        assert!(collect(b"FLV\x02\x05\0\0\0\x09\0\0\0\0").is_err());
        assert!(collect(&base_flv(0x05, 8)).is_err());
        let mut bad_p0 = base_flv(0x05, 9);
        bad_p0[12] = 1;
        assert!(collect(&bad_p0).is_err());

        // 加密、StreamID、HEVC(12 / ExHeader)、未知音訊、tag size 錯誤、半包、超長
        for mut bad in [
            {
                let mut v = base_flv(5, 9);
                push_tag(&mut v, 0x29, 0, 0, &[0x17, 0, 0, 0, 0, 1]);
                v
            },
            {
                let mut v = base_flv(5, 9);
                push_tag(&mut v, 9, 0, 1, &[0x17, 0, 0, 0, 0, 1]);
                v
            },
            {
                let mut v = base_flv(5, 9);
                push_tag(&mut v, 9, 0, 0, &[0x1C, 0, 0, 0, 0, 1]);
                v
            },
            {
                let mut v = base_flv(5, 9);
                push_tag(&mut v, 9, 0, 0, &[0x90, b'h', b'v', b'c', b'1']);
                v
            },
            {
                let mut v = base_flv(5, 9);
                push_tag(&mut v, 8, 0, 0, &[0x2F, 0, 1]);
                v
            },
            {
                let mut v = base_flv(5, 9);
                push_tag(&mut v, 10, 0, 0, &[1]);
                v
            },
            {
                let mut v = base_flv(5, 9);
                push_tag(&mut v, 8, 0, 0, &[0xAF, 1, 9]);
                *v.last_mut().unwrap() ^= 1;
                v
            },
            {
                let mut v = base_flv(5, 9);
                push_tag(&mut v, 8, 0, 0, &[0xAF, 1, 9]);
                v.pop();
                v
            },
            {
                let mut v = base_flv(5, 9);
                v.extend_from_slice(&[9, 0xFF, 0xFF, 0xFF, 0, 0, 0, 0, 0, 0, 0]);
                v
            },
        ] {
            assert!(collect(&bad).is_err(), "expected err for len={}", bad.len());
            bad.clear();
        }
    }
}
