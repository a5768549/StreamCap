use anyhow::{anyhow, bail, ensure, Result};

const MAX_PARAM_NAL: usize = 4096;
const MAX_DIM_MBS: u64 = 4096;

pub struct Avcc {
    nal_len_size: usize,
    sps: Vec<Vec<u8>>,
    pps: Vec<Vec<u8>>,
    pub dims: (u16, u16),
}

struct BitReader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn read_bit(&mut self) -> Result<u8> {
        let idx = self.pos >> 3;
        ensure!(idx < self.data.len(), "bitstream EOF");
        let shift = 7 - (self.pos & 7);
        self.pos += 1;
        Ok((self.data[idx] >> shift) & 1)
    }

    fn read_bits(&mut self, n: u8) -> Result<u32> {
        ensure!(n <= 32, "invalid bit width");
        let mut v = 0u32;
        for _ in 0..n {
            v = (v << 1) | u32::from(self.read_bit()?);
        }
        Ok(v)
    }

    fn read_ue(&mut self) -> Result<u32> {
        let mut lz = 0u8;
        while self.read_bit()? == 0 {
            lz += 1;
            ensure!(lz < 32, "exp-golomb overflow");
        }
        if lz == 0 {
            return Ok(0);
        }
        let suffix = self.read_bits(lz)?;
        Ok(((1u32 << lz) - 1) + suffix)
    }

    fn read_se(&mut self) -> Result<i32> {
        let c = u64::from(self.read_ue()?);
        if c == 0 {
            return Ok(0);
        }
        if c & 1 == 1 {
            i32::try_from((c + 1) >> 1).map_err(|_| anyhow!("se overflow"))
        } else {
            let v = i32::try_from(c >> 1).map_err(|_| anyhow!("se overflow"))?;
            v.checked_neg().ok_or_else(|| anyhow!("se overflow"))
        }
    }
}

fn is_high_profile(p: u8) -> bool {
    matches!(p, 100 | 110 | 122 | 244)
}

fn is_supported_profile(p: u8) -> bool {
    matches!(p, 66 | 77) || is_high_profile(p)
}

fn read_u16(buf: &[u8], pos: &mut usize) -> Result<usize> {
    let end = pos
        .checked_add(2)
        .ok_or_else(|| anyhow!("offset overflow"))?;
    ensure!(end <= buf.len(), "AVCC EOF");
    let v = u16::from_be_bytes([buf[*pos], buf[*pos + 1]]);
    *pos = end;
    Ok(usize::from(v))
}

fn read_slice<'a>(buf: &'a [u8], pos: &mut usize, len: usize) -> Result<&'a [u8]> {
    let end = pos
        .checked_add(len)
        .ok_or_else(|| anyhow!("offset overflow"))?;
    ensure!(end <= buf.len(), "AVCC EOF");
    let s = &buf[*pos..end];
    *pos = end;
    Ok(s)
}

fn extract_rbsp(payload: &[u8]) -> Result<Vec<u8>> {
    ensure!(
        !payload.is_empty() && payload.len() <= MAX_PARAM_NAL,
        "invalid NAL size"
    );
    let mut out = Vec::with_capacity(payload.len());
    let mut zeros = 0u8;
    let mut i = 0;
    while i < payload.len() {
        let b = payload[i];
        if zeros == 2 {
            if b == 0x03 {
                ensure!(
                    i + 1 < payload.len() && payload[i + 1] <= 0x03,
                    "invalid EPB"
                );
                zeros = 0;
                i += 1;
                continue;
            }
            ensure!(b > 0x02, "forbidden start code in NAL");
            zeros = 0;
        }
        out.push(b);
        zeros = if b == 0 { zeros + 1 } else { 0 };
        i += 1;
    }
    Ok(out)
}

fn skip_scaling_list(br: &mut BitReader<'_>, size: usize) -> Result<()> {
    let (mut last_scale, mut next_scale) = (8i32, 8i32);
    for _ in 0..size {
        if next_scale != 0 {
            let delta = br.read_se()?;
            ensure!((-128..=127).contains(&delta), "delta_scale out of range");
            next_scale = (last_scale + delta + 256) % 256;
        }
        last_scale = if next_scale == 0 {
            last_scale
        } else {
            next_scale
        };
    }
    Ok(())
}

fn parse_sps(nal: &[u8]) -> Result<(u32, (u16, u16), u8)> {
    ensure!(nal.len() >= 4, "truncated SPS");
    ensure!(
        (nal[0] & 0x80) == 0 && (nal[0] & 0x1F) == 7,
        "invalid SPS header"
    );
    let rbsp = extract_rbsp(&nal[1..])?;
    let mut br = BitReader::new(&rbsp);
    let profile = br.read_bits(8)? as u8;
    ensure!(
        is_supported_profile(profile),
        "unsupported H264 profile {}",
        profile
    );
    let _constraint = br.read_bits(8)?;
    let level = br.read_bits(8)? as u8;
    ensure!(level > 0, "invalid AVC level");
    let sps_id = br.read_ue()?;
    ensure!(sps_id <= 31, "sps_id out of range");

    let (mut chroma_idc, mut sep_plane) = (1u32, false);
    if is_high_profile(profile) {
        chroma_idc = br.read_ue()?;
        ensure!(chroma_idc <= 3, "chroma_format_idc out of range");
        if chroma_idc == 3 {
            sep_plane = br.read_bit()? == 1;
        }
        ensure!(br.read_ue()? <= 6, "bit_depth_luma out of range");
        ensure!(br.read_ue()? <= 6, "bit_depth_chroma out of range");
        let _ = br.read_bit()?;
        if br.read_bit()? == 1 {
            let cnt = if chroma_idc != 3 { 8 } else { 12 };
            for i in 0..cnt {
                if br.read_bit()? == 1 {
                    skip_scaling_list(&mut br, if i < 6 { 16 } else { 64 })?;
                }
            }
        }
    }

    ensure!(br.read_ue()? <= 12, "log2_max_frame_num out of range");
    let poc_type = br.read_ue()?;
    match poc_type {
        0 => ensure!(br.read_ue()? <= 12, "log2_max_poc_lsb out of range"),
        1 => {
            let _ = br.read_bit()?;
            let _ = br.read_se()?;
            let _ = br.read_se()?;
            let n = br.read_ue()?;
            ensure!(n <= 255, "poc cycle count out of range");
            for _ in 0..n {
                let _ = br.read_se()?;
            }
        }
        2 => {}
        _ => bail!("invalid pic_order_cnt_type"),
    }
    ensure!(br.read_ue()? <= 16, "max_num_ref_frames out of range");
    let _ = br.read_bit()?;

    let w_mbs = u64::from(br.read_ue()?)
        .checked_add(1)
        .ok_or_else(|| anyhow!("width overflow"))?;
    let h_map = u64::from(br.read_ue()?)
        .checked_add(1)
        .ok_or_else(|| anyhow!("height overflow"))?;
    let frame_mbs_only = br.read_bit()?;
    if frame_mbs_only == 0 {
        let _ = br.read_bit()?;
    }
    let _ = br.read_bit()?;

    let frame_mult = 2u64 - u64::from(frame_mbs_only);
    ensure!(
        w_mbs <= MAX_DIM_MBS && h_map.saturating_mul(frame_mult) <= MAX_DIM_MBS,
        "dimensions too large"
    );
    let raw_w = w_mbs
        .checked_mul(16)
        .ok_or_else(|| anyhow!("width overflow"))?;
    let raw_h = h_map
        .checked_mul(frame_mult)
        .and_then(|v| v.checked_mul(16))
        .ok_or_else(|| anyhow!("height overflow"))?;

    let (cl, cr, ct, cb) = if br.read_bit()? == 1 {
        (br.read_ue()?, br.read_ue()?, br.read_ue()?, br.read_ue()?)
    } else {
        (0, 0, 0, 0)
    };
    let _vui_flag = br.read_bit()?;

    let chroma_array = if sep_plane { 0 } else { chroma_idc };
    let (ux, uy) = match chroma_array {
        0 => (1u64, frame_mult),
        1 => (2, 2 * frame_mult),
        2 => (2, frame_mult),
        3 => (1, frame_mult),
        _ => bail!("invalid chroma array"),
    };
    let crop_w = u64::from(cl)
        .checked_add(u64::from(cr))
        .and_then(|v| v.checked_mul(ux))
        .ok_or_else(|| anyhow!("crop width overflow"))?;
    let crop_h = u64::from(ct)
        .checked_add(u64::from(cb))
        .and_then(|v| v.checked_mul(uy))
        .ok_or_else(|| anyhow!("crop height overflow"))?;
    ensure!(crop_w < raw_w && crop_h < raw_h, "crop exceeds frame size");

    let w = u16::try_from(raw_w - crop_w).map_err(|_| anyhow!("width exceeds u16"))?;
    let h = u16::try_from(raw_h - crop_h).map_err(|_| anyhow!("height exceeds u16"))?;
    ensure!(w > 0 && h > 0, "zero dimensions");
    Ok((sps_id, (w, h), profile))
}

fn validate_pps(nal: &[u8], sps_ids: &[u32]) -> Result<()> {
    ensure!(nal.len() >= 2, "truncated PPS");
    ensure!(
        (nal[0] & 0x80) == 0 && (nal[0] & 0x1F) == 8,
        "invalid PPS header"
    );
    let rbsp = extract_rbsp(&nal[1..])?;
    let mut br = BitReader::new(&rbsp);
    ensure!(br.read_ue()? <= 255, "pps_id out of range");
    let sps_id = br.read_ue()?;
    ensure!(
        sps_id <= 31 && sps_ids.contains(&sps_id),
        "PPS references unknown SPS"
    );
    Ok(())
}

pub fn parse_avcc(avcc: &[u8]) -> Result<Avcc> {
    ensure!(avcc.len() >= 7, "AVCC too short");
    ensure!(avcc[0] == 1, "unsupported AVCC version");
    let profile = avcc[1];
    ensure!(
        is_supported_profile(profile),
        "unsupported AVC profile {}",
        profile
    );
    ensure!(avcc[3] > 0, "invalid AVC level");
    ensure!(
        (avcc[4] & 0xFC) == 0xFC,
        "invalid AVCC lengthSize reserved bits"
    );
    let nal_len_size = usize::from((avcc[4] & 0x03) + 1);
    ensure!(
        matches!(nal_len_size, 1 | 2 | 4),
        "unsupported nalLengthSize"
    );
    ensure!(
        (avcc[5] & 0xE0) == 0xE0,
        "invalid AVCC numSPS reserved bits"
    );
    let num_sps = usize::from(avcc[5] & 0x1F);
    ensure!(num_sps >= 1, "AVCC missing SPS");

    let mut pos = 6usize;
    let mut sps = Vec::with_capacity(num_sps);
    let mut sps_ids = Vec::with_capacity(num_sps);
    let mut dims = None;
    for i in 0..num_sps {
        let len = read_u16(avcc, &mut pos)?;
        let nal = read_slice(avcc, &mut pos, len)?;
        let (sid, d, sp) = parse_sps(nal)?;
        if i == 0 {
            ensure!(sp == profile, "SPS profile mismatch with AVCC");
            dims = Some(d);
        }
        sps_ids.push(sid);
        ensure!(dims == Some(d), "mixed SPS dimensions");
        sps.push(nal.to_vec());
    }

    ensure!(pos < avcc.len(), "AVCC missing numPPS");
    let num_pps = usize::from(avcc[pos]);
    pos += 1;
    ensure!(num_pps >= 1, "AVCC missing PPS");
    let mut pps = Vec::with_capacity(num_pps);
    for _ in 0..num_pps {
        let len = read_u16(avcc, &mut pos)?;
        let nal = read_slice(avcc, &mut pos, len)?;
        validate_pps(nal, &sps_ids)?;
        pps.push(nal.to_vec());
    }

    if pos < avcc.len() {
        ensure!(is_high_profile(profile), "trailing bytes in AVCC");
        let ext = read_slice(avcc, &mut pos, 4)?;
        ensure!((ext[0] & 0xFC) == 0xFC, "invalid AVCC chroma ext");
        ensure!(
            (ext[1] & 0xF8) == 0xF8 && (ext[1] & 0x07) <= 6,
            "invalid AVCC luma depth ext"
        );
        ensure!(
            (ext[2] & 0xF8) == 0xF8 && (ext[2] & 0x07) <= 6,
            "invalid AVCC chroma depth ext"
        );
        for _ in 0..usize::from(ext[3]) {
            let len = read_u16(avcc, &mut pos)?;
            let nal = read_slice(avcc, &mut pos, len)?;
            ensure!(
                !nal.is_empty() && (nal[0] & 0x80) == 0 && (nal[0] & 0x1F) == 13,
                "invalid SPS ext"
            );
        }
        ensure!(pos == avcc.len(), "trailing bytes in AVCC ext");
    }

    Ok(Avcc {
        nal_len_size,
        sps,
        pps,
        dims: dims.ok_or_else(|| anyhow!("missing SPS"))?,
    })
}

#[cfg(test)]
pub fn dimensions(avcc: &[u8]) -> Result<(u16, u16)> {
    Ok(parse_avcc(avcc)?.dims)
}

#[cfg(test)]
fn check_au(avcc: &[u8], au: &[u8]) -> Result<bool> {
    validate_au(&parse_avcc(avcc)?, au)
}
pub fn validate_au(cfg: &Avcc, au: &[u8]) -> Result<bool> {
    ensure!(!au.is_empty(), "empty access unit");
    let mut pos = 0usize;
    let mut has_idr = false;
    let mut has_non_idr = false;
    while pos < au.len() {
        ensure!(au.len() - pos >= cfg.nal_len_size, "truncated NAL length");
        let mut len = 0usize;
        for &b in &au[pos..pos + cfg.nal_len_size] {
            len = (len << 8) | usize::from(b);
        }
        pos += cfg.nal_len_size;
        ensure!(len > 0, "zero-length NAL");
        let end = pos
            .checked_add(len)
            .ok_or_else(|| anyhow!("NAL length overflow"))?;
        ensure!(end <= au.len(), "truncated NAL payload");
        let nal = &au[pos..end];
        pos = end;

        ensure!((nal[0] & 0x80) == 0, "forbidden_zero_bit set");
        let nri = (nal[0] >> 5) & 0x03;
        match nal[0] & 0x1F {
            1 => {
                ensure!(nal.len() >= 2, "truncated non-IDR slice");
                has_non_idr = true;
            }
            5 => {
                ensure!(nri != 0 && nal.len() >= 2, "invalid IDR slice");
                has_idr = true;
            }
            6 | 9 => ensure!(nal.len() >= 2, "truncated SEI/AUD"),
            7 => ensure!(
                cfg.sps.iter().any(|s| s.as_slice() == nal),
                "in-band SPS mismatch"
            ),
            8 => ensure!(
                cfg.pps.iter().any(|s| s.as_slice() == nal),
                "in-band PPS mismatch"
            ),
            10..=12 => {}
            t => bail!("unsupported NAL type {}", t),
        }
    }
    ensure!(has_idr || has_non_idr, "access unit without a picture");
    ensure!(!(has_idr && has_non_idr), "mixed IDR and non-IDR slices");
    Ok(has_idr)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Bw {
        buf: Vec<u8>,
        cur: u8,
        bits: u8,
    }

    impl Bw {
        fn new() -> Self {
            Self {
                buf: Vec::new(),
                cur: 0,
                bits: 0,
            }
        }
        fn bit(&mut self, b: u8) {
            self.cur = (self.cur << 1) | (b & 1);
            self.bits += 1;
            if self.bits == 8 {
                self.buf.push(self.cur);
                self.cur = 0;
                self.bits = 0;
            }
        }
        fn bits(&mut self, v: u32, n: u8) {
            for i in (0..n).rev() {
                self.bit(((v >> i) & 1) as u8);
            }
        }
        fn ue(&mut self, v: u32) {
            let c = u64::from(v) + 1;
            let n = 64 - c.leading_zeros() as u8;
            for _ in 0..n - 1 {
                self.bit(0);
            }
            for i in (0..n).rev() {
                self.bit(((c >> i) & 1) as u8);
            }
        }
        fn se(&mut self, v: i32) {
            let c = if v <= 0 {
                (-v as u32) * 2
            } else {
                (v as u32) * 2 - 1
            };
            self.ue(c);
        }
        fn into_nal(mut self, hdr: u8) -> Vec<u8> {
            self.bit(1);
            while self.bits != 0 {
                self.bit(0);
            }
            let mut out = vec![hdr];
            let mut z = 0u8;
            for b in self.buf {
                if z == 2 && b <= 3 {
                    out.push(3);
                    z = 0;
                }
                out.push(b);
                z = if b == 0 { z + 1 } else { 0 };
            }
            out
        }
    }

    fn mk_pps() -> Vec<u8> {
        let mut w = Bw::new();
        w.ue(0);
        w.ue(0);
        w.into_nal(0x68)
    }

    fn mk_avcc(sps: &[u8], pps: &[u8], len_m1: u8, ext: &[u8]) -> Vec<u8> {
        let mut v = vec![1, sps[1], sps[2], sps[3], 0xFC | len_m1, 0xE1];
        v.extend_from_slice(&(sps.len() as u16).to_be_bytes());
        v.extend_from_slice(sps);
        v.push(1);
        v.extend_from_slice(&(pps.len() as u16).to_be_bytes());
        v.extend_from_slice(pps);
        v.extend_from_slice(ext);
        v
    }

    fn mk_au(nals: &[&[u8]]) -> Vec<u8> {
        let mut out = Vec::new();
        for n in nals {
            out.extend_from_slice(&(n.len() as u32).to_be_bytes());
            out.extend_from_slice(n);
        }
        out
    }

    fn baseline_1080p_sps() -> Vec<u8> {
        let mut w = Bw::new();
        w.bits(66, 8);
        w.bits(0xC0, 8);
        w.bits(40, 8);
        w.ue(0);
        w.ue(0);
        w.ue(0);
        w.ue(0);
        w.ue(1);
        w.bit(0);
        w.ue(119);
        w.ue(67);
        w.bit(1);
        w.bit(1);
        w.bit(1);
        w.ue(0);
        w.ue(0);
        w.ue(0);
        w.ue(4);
        w.bit(0);
        w.into_nal(0x67)
    }

    #[test]
    fn baseline_and_high_dims() {
        let pps = mk_pps();
        let avcc = mk_avcc(&baseline_1080p_sps(), &pps, 3, &[]);
        assert_eq!(dimensions(&avcc).unwrap(), (1920, 1080));

        // High 4:2:2 + scaling list + POC type 1 (觸發 EPB) + 交錯場裁切
        let mut w = Bw::new();
        w.bits(122, 8);
        w.bits(0, 8);
        w.bits(41, 8);
        w.ue(0);
        w.ue(2);
        w.ue(0);
        w.ue(0);
        w.bit(0);
        w.bit(1);
        for i in 0..8 {
            if i == 0 {
                w.bit(1);
                w.se(-8);
            } else if i == 6 {
                w.bit(1);
                w.se(2);
                w.se(-10);
            } else {
                w.bit(0);
            }
        }
        w.ue(0);
        w.ue(1);
        w.bit(0);
        w.se(1 << 29);
        w.se(-3);
        w.ue(2);
        w.se(1);
        w.se(-1);
        w.ue(2);
        w.bit(0);
        w.ue(44);
        w.ue(17);
        w.bit(0);
        w.bit(1);
        w.bit(1);
        w.bit(1);
        w.ue(2);
        w.ue(2);
        w.ue(1);
        w.ue(1);
        w.bit(0);
        let sps_hi = w.into_nal(0x67);
        assert!(sps_hi.windows(3).any(|x| x == [0, 0, 3]));
        let avcc_hi = mk_avcc(&sps_hi, &pps, 3, &[0xFE, 0xF8, 0xF8, 0]);
        assert_eq!(dimensions(&avcc_hi).unwrap(), (712, 572));

        // High 4:4:4 separate_colour_plane_flag=1
        let mut w4 = Bw::new();
        w4.bits(244, 8);
        w4.bits(0, 8);
        w4.bits(40, 8);
        w4.ue(0);
        w4.ue(3);
        w4.bit(1);
        w4.ue(0);
        w4.ue(0);
        w4.bit(0);
        w4.bit(0);
        w4.ue(0);
        w4.ue(2);
        w4.ue(1);
        w4.bit(0);
        w4.ue(1);
        w4.ue(1);
        w4.bit(1);
        w4.bit(1);
        w4.bit(1);
        w4.ue(1);
        w4.ue(2);
        w4.ue(3);
        w4.ue(4);
        w4.bit(0);
        let avcc4 = mk_avcc(&w4.into_nal(0x67), &pps, 3, &[]);
        assert_eq!(dimensions(&avcc4).unwrap(), (29, 25));
    }

    #[test]
    fn reject_invalid_and_check_au() {
        let sps = baseline_1080p_sps();
        let pps = mk_pps();
        let avcc = mk_avcc(&sps, &pps, 3, &[]);
        assert!(dimensions(&mk_avcc(&sps, &pps, 2, &[])).is_err());
        let mut bad_epb = sps.clone();
        bad_epb.extend_from_slice(&[0, 0, 3, 4]);
        assert!(dimensions(&mk_avcc(&bad_epb, &pps, 3, &[])).is_err());
        let eg_ovf = [0x67, 66, 0, 40, 0, 0, 3, 0, 0, 3, 0, 0, 3, 0, 0, 3, 0];
        assert!(dimensions(&mk_avcc(&eg_ovf, &pps, 3, &[])).is_err());

        let aud = [0x09u8, 0xF0];
        let sei = [0x06u8, 0x05, 0x01, 0x00, 0x80];
        let idr = [0x65u8, 0x88, 0x80];
        let slc = [0x41u8, 0x9A, 0x00];
        assert!(check_au(&avcc, &mk_au(&[&aud, &sei, &sps, &pps, &idr])).unwrap());
        assert!(!check_au(&avcc, &mk_au(&[&sei, &slc])).unwrap());

        let mut bad_sps = sps.clone();
        *bad_sps.last_mut().unwrap() ^= 1;
        assert!(check_au(&avcc, &mk_au(&[&bad_sps, &idr])).is_err());
        assert!(check_au(&avcc, &mk_au(&[&idr, &slc])).is_err());
        assert!(check_au(&avcc, &[]).is_err());
        assert!(check_au(&avcc, &[0, 0, 0, 5, 0x65, 0x88]).is_err());
    }
}
