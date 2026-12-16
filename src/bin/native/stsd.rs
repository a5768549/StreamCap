use anyhow::{anyhow, bail, ensure, Result};

const MAX_AVCC_LEN: usize = 64 * 1024;
const MAX_ASC_LEN: usize = 4096;
const MAX_DESCR_LEN: usize = 0x0fff_ffff;
const AAC_SAMPLE_RATES: [u32; 13] = [
    96_000, 88_200, 64_000, 48_000, 44_100, 32_000, 24_000, 22_050, 16_000, 12_000, 11_025, 8_000,
    7_350,
];

struct BitReader<'a> {
    data: &'a [u8],
    bit_pos: usize,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, bit_pos: 0 }
    }

    fn remaining(&self) -> usize {
        self.data.len() * 8 - self.bit_pos
    }

    fn read_bits(&mut self, count: usize) -> Result<u32> {
        ensure!(count <= 32 && self.remaining() >= count, "位元串流截斷");
        let mut val = 0u32;
        for _ in 0..count {
            let byte = self.data[self.bit_pos >> 3];
            let shift = 7 - (self.bit_pos & 7);
            val = (val << 1) | u32::from((byte >> shift) & 1);
            self.bit_pos += 1;
        }
        Ok(val)
    }

    fn rest_all_zero(&self) -> bool {
        let mut pos = self.bit_pos;
        while pos < self.data.len() * 8 {
            if (pos & 7) == 0 {
                return self.data[pos >> 3..].iter().all(|&b| b == 0);
            }
            if ((self.data[pos >> 3] >> (7 - (pos & 7))) & 1) != 0 {
                return false;
            }
            pos += 1;
        }
        true
    }
}

/// 解析 AudioSpecificConfig，僅允許 AAC-LC（單/雙聲道、8-48kHz），拒絕 HE-AAC 與異常值。
pub fn aac_config(asc: &[u8]) -> Result<(u32, u16)> {
    ensure!(asc.len() >= 2, "AudioSpecificConfig 長度不足");
    ensure!(asc.len() <= MAX_ASC_LEN, "AudioSpecificConfig 超過大小上限");

    let mut br = BitReader::new(asc);
    let aot = br.read_bits(5)?;
    ensure!(aot == 2, "僅支援 AAC-LC (AOT=2)，實際為 {aot}");

    let freq_idx = br.read_bits(4)?;
    let sample_rate = if freq_idx == 15 {
        br.read_bits(24)?
    } else if let Some(&rate) = AAC_SAMPLE_RATES.get(freq_idx as usize) {
        rate
    } else {
        bail!("無效的採樣率索引: {freq_idx}");
    };
    ensure!(
        (8_000..=48_000).contains(&sample_rate),
        "不支援的採樣率: {sample_rate}"
    );

    let chan_cfg = br.read_bits(4)?;
    ensure!(
        chan_cfg == 1 || chan_cfg == 2,
        "僅支援單聲道或雙聲道，實際為 {chan_cfg}"
    );

    // GASpecificConfig (AAC-LC)
    ensure!(
        br.read_bits(3)? == 0,
        "only AAC-LC 1024-sample frames without extensions are supported"
    );

    // 檢查可選同步擴充，允許顯式 sbrPresentFlag=0，拒絕 HE-AAC / HE-AACv2
    while br.remaining() >= 16 {
        if br.rest_all_zero() {
            break;
        }
        let sync_ext = br.read_bits(11)?;
        match sync_ext {
            0x2b7 => {
                let ext_aot = br.read_bits(5)?;
                ensure!(ext_aot == 5, "不支援的擴充音訊類型: {ext_aot}");
                ensure!(br.remaining() >= 1, "SBR 擴充位元截斷");
                ensure!(br.read_bits(1)? == 0, "不支援 HE-AAC (SBR)");
            }
            0x548 => {
                ensure!(br.remaining() >= 1, "PS 擴充位元截斷");
                ensure!(br.read_bits(1)? == 0, "不支援 HE-AACv2 (PS)");
            }
            _ => bail!("未知的 AudioSpecificConfig 同步擴充: 0x{sync_ext:03x}"),
        }
    }
    ensure!(br.rest_all_zero(), "AudioSpecificConfig 含異常尾端位元");

    Ok((sample_rate, chan_cfg as u16))
}

fn push_box(out: &mut Vec<u8>, box_type: &[u8; 4], payload: &[u8]) -> Result<()> {
    let total = 8usize
        .checked_add(payload.len())
        .ok_or_else(|| anyhow!("MP4 box 長度溢位"))?;
    let size = u32::try_from(total).map_err(|_| anyhow!("MP4 box 長度超過 u32 上限"))?;
    out.extend_from_slice(&size.to_be_bytes());
    out.extend_from_slice(box_type);
    out.extend_from_slice(payload);
    Ok(())
}

fn push_full_box(
    out: &mut Vec<u8>,
    box_type: &[u8; 4],
    version: u8,
    flags: [u8; 3],
    payload: &[u8],
) -> Result<()> {
    let total = 12usize
        .checked_add(payload.len())
        .ok_or_else(|| anyhow!("MP4 FullBox 長度溢位"))?;
    let size = u32::try_from(total).map_err(|_| anyhow!("MP4 FullBox 長度超過 u32 上限"))?;
    out.extend_from_slice(&size.to_be_bytes());
    out.extend_from_slice(box_type);
    out.push(version);
    out.extend_from_slice(&flags);
    out.extend_from_slice(payload);
    Ok(())
}

fn wrap_stsd(entry: &[u8]) -> Result<Vec<u8>> {
    let mut payload = Vec::with_capacity(4 + entry.len());
    payload.extend_from_slice(&1u32.to_be_bytes());
    payload.extend_from_slice(entry);
    let mut out = Vec::with_capacity(12 + payload.len());
    push_full_box(&mut out, b"stsd", 0, [0; 3], &payload)?;
    Ok(out)
}

fn push_descr_len(out: &mut Vec<u8>, len: usize) -> Result<()> {
    ensure!(len <= MAX_DESCR_LEN, "descriptor 長度超過 28-bit 上限");
    if len >= 0x20_0000 {
        out.push(((len >> 21) as u8 & 0x7f) | 0x80);
    }
    if len >= 0x4000 {
        out.push(((len >> 14) as u8 & 0x7f) | 0x80);
    }
    if len >= 0x80 {
        out.push(((len >> 7) as u8 & 0x7f) | 0x80);
    }
    out.push((len as u8) & 0x7f);
    Ok(())
}

fn build_descr(tag: u8, payload: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(5 + payload.len());
    out.push(tag);
    push_descr_len(&mut out, payload.len())?;
    out.extend_from_slice(payload);
    Ok(out)
}

/// 產生含 avc1 + avcC 的完整視訊 stsd box。
pub fn video(avcc: &[u8], width: u16, height: u16) -> Result<Vec<u8>> {
    ensure!(width > 0 && height > 0, "視訊寬高必須大於 0");
    ensure!(avcc.len() >= 7, "avcC 長度不足");
    ensure!(avcc.len() <= MAX_AVCC_LEN, "avcC 超過大小上限");
    ensure!(avcc[0] == 1, "無效的 avcC 版本: {}", avcc[0]);

    let mut avcc_box = Vec::with_capacity(8 + avcc.len());
    push_box(&mut avcc_box, b"avcC", avcc)?;

    let mut body = Vec::with_capacity(78 + avcc_box.len());
    body.extend_from_slice(&[0u8; 6]);
    body.extend_from_slice(&1u16.to_be_bytes());
    body.extend_from_slice(&[0u8; 16]);
    body.extend_from_slice(&width.to_be_bytes());
    body.extend_from_slice(&height.to_be_bytes());
    body.extend_from_slice(&0x0048_0000u32.to_be_bytes());
    body.extend_from_slice(&0x0048_0000u32.to_be_bytes());
    body.extend_from_slice(&0u32.to_be_bytes());
    body.extend_from_slice(&1u16.to_be_bytes());
    body.extend_from_slice(&[0u8; 32]);
    body.extend_from_slice(&0x0018u16.to_be_bytes());
    body.extend_from_slice(&(-1i16).to_be_bytes());
    body.extend_from_slice(&avcc_box);

    let mut avc1 = Vec::with_capacity(8 + body.len());
    push_box(&mut avc1, b"avc1", &body)?;
    wrap_stsd(&avc1)
}

/// 產生含 mp4a + esds（ES_ID=2、保留完整 extradata）的完整音訊 stsd box。
pub fn audio(asc: &[u8], bitrate: u32) -> Result<Vec<u8>> {
    let (sample_rate, channels) = aac_config(asc)?;

    let dec_spec = build_descr(0x05, asc)?;
    let mut dec_cfg_body = Vec::with_capacity(13 + dec_spec.len());
    dec_cfg_body.push(0x40);
    dec_cfg_body.push(0x15);
    dec_cfg_body.extend_from_slice(&[0u8; 3]);
    dec_cfg_body.extend_from_slice(&bitrate.to_be_bytes());
    dec_cfg_body.extend_from_slice(&bitrate.to_be_bytes());
    dec_cfg_body.extend_from_slice(&dec_spec);
    let dec_cfg = build_descr(0x04, &dec_cfg_body)?;

    let sl_cfg = build_descr(0x06, &[0x02])?;
    let mut es_body = Vec::with_capacity(3 + dec_cfg.len() + sl_cfg.len());
    es_body.extend_from_slice(&2u16.to_be_bytes());
    es_body.push(0x00);
    es_body.extend_from_slice(&dec_cfg);
    es_body.extend_from_slice(&sl_cfg);
    let es_descr = build_descr(0x03, &es_body)?;

    let mut esds = Vec::with_capacity(12 + es_descr.len());
    push_full_box(&mut esds, b"esds", 0, [0; 3], &es_descr)?;

    let mut body = Vec::with_capacity(28 + esds.len());
    body.extend_from_slice(&[0u8; 6]);
    body.extend_from_slice(&1u16.to_be_bytes());
    body.extend_from_slice(&[0u8; 8]);
    body.extend_from_slice(&channels.to_be_bytes());
    body.extend_from_slice(&16u16.to_be_bytes());
    body.extend_from_slice(&0u16.to_be_bytes());
    body.extend_from_slice(&0u16.to_be_bytes());
    body.extend_from_slice(&(sample_rate << 16).to_be_bytes());
    body.extend_from_slice(&esds);

    let mut mp4a = Vec::with_capacity(8 + body.len());
    push_box(&mut mp4a, b"mp4a", &body)?;
    wrap_stsd(&mp4a)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aac_config_valid_and_reject() {
        assert_eq!(aac_config(&[0x11, 0x90]).unwrap(), (48_000, 2));
        assert_eq!(
            aac_config(&[0x11, 0x88, 0x56, 0xe5, 0x00]).unwrap(),
            (48_000, 1)
        );
        assert_eq!(aac_config(&[0x12, 0x10]).unwrap(), (44_100, 2));
        assert_eq!(aac_config(&[0x15, 0x88]).unwrap(), (8_000, 1));

        for bad in [
            &[][..],
            &[0x11],
            &[0x2b, 0x92, 0x08, 0x00],
            &[0x13, 0x90, 0x56, 0xe5, 0xa0],
            &[0x10, 0x10],
            &[0x16, 0x10],
            &[0x11, 0x80],
            &[0x11, 0x98],
            &[0x11, 0x90, 0x56],
        ] {
            assert!(aac_config(bad).is_err(), "應拒絕: {bad:02x?}");
        }
        assert!(aac_config(&vec![0x11; MAX_ASC_LEN + 1]).is_err());
    }

    #[test]
    fn video_stsd_layout_and_limits() {
        let avcc = [1, 0x64, 0x00, 0x1f, 0xff, 0xe0, 0x00];
        let b = video(&avcc, 1920, 1080).unwrap();
        assert_eq!(b.len(), 117);
        assert_eq!(&b[0..8], &[0, 0, 0, 117, b's', b't', b's', b'd']);
        assert_eq!(&b[12..16], &1u32.to_be_bytes());
        assert_eq!(&b[16..24], &[0, 0, 0, 101, b'a', b'v', b'c', b'1']);
        assert_eq!(&b[48..52], &[0x07, 0x80, 0x04, 0x38]);
        assert_eq!(&b[102..110], &[0, 0, 0, 15, b'a', b'v', b'c', b'C']);
        assert_eq!(&b[110..], &avcc);

        assert!(video(&avcc, 0, 1080).is_err());
        assert!(video(&[0, 0, 0, 0, 0, 0, 0], 640, 360).is_err());
        assert!(video(&vec![1; MAX_AVCC_LEN + 1], 640, 360).is_err());
    }

    #[test]
    fn audio_stsd_and_vlq() {
        let asc = [0x11, 0x88, 0x56, 0xe5, 0x00];
        let b = audio(&asc, 128_000).unwrap();
        assert_eq!(b.len(), 94);
        assert_eq!(&b[0..8], &[0, 0, 0, 94, b's', b't', b's', b'd']);
        assert_eq!(&b[20..24], b"mp4a");
        assert_eq!(&b[40..44], &[0, 1, 0, 16]);
        assert_eq!(&b[48..52], &(48_000u32 << 16).to_be_bytes());
        assert_eq!(&b[56..60], b"esds");
        assert_eq!(&b[64..69], &[0x03, 28, 0, 2, 0]);
        assert_eq!(&b[76..84], &[0, 1, 0xf4, 0, 0, 1, 0xf4, 0]);
        assert_eq!(&b[84..91], &[0x05, 5, 0x11, 0x88, 0x56, 0xe5, 0x00]);
        assert_eq!(&b[91..94], &[0x06, 0x01, 0x02]);

        let mut padded = vec![0u8; 130];
        padded[..2].copy_from_slice(&[0x11, 0x90]);
        let b2 = audio(&padded, 0).unwrap();
        assert_eq!(&b2[64..69], &[0x03, 0x81, 0x1b, 0x00, 0x02]);

        let mut v = Vec::new();
        push_descr_len(&mut v, 127).unwrap();
        push_descr_len(&mut v, 128).unwrap();
        push_descr_len(&mut v, 16_384).unwrap();
        push_descr_len(&mut v, 2_097_152).unwrap();
        assert_eq!(
            v,
            [0x7f, 0x81, 0x00, 0x81, 0x80, 0x00, 0x81, 0x80, 0x80, 0x00]
        );
        assert!(push_descr_len(&mut v, MAX_DESCR_LEN + 1).is_err());
    }
}
