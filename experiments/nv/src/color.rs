use anyhow::{anyhow, ensure};

pub const MAX_DIM: usize = 16_384;
const UV_BIAS: i32 = (128 << 18) + (1 << 17);

pub fn pack(pixels: &[[u8; 4]], w: usize, h: usize, out: &mut Vec<u8>) -> anyhow::Result<()> {
    ensure!(w > 0 && h > 0, "尺寸不可為 0");
    ensure!(w <= MAX_DIM && h <= MAX_DIM, "尺寸超過上限 {MAX_DIM}");
    ensure!((w & 1) == 0 && (h & 1) == 0, "寬高必須為偶數");
    let count = w.checked_mul(h).ok_or_else(|| anyhow!("像素數量溢位"))?;
    ensure!(pixels.len() == count, "輸入像素長度不符");
    let out_len = count
        .checked_mul(3)
        .ok_or_else(|| anyhow!("輸出長度溢位"))?;

    out.resize(out_len, 0);
    let (y_plane, uv_plane) = out.split_at_mut(count * 2);

    for (&[r, g, b, a], dst) in pixels.iter().zip(y_plane.as_chunks_mut::<2>().0) {
        let y = (16_829 * u32::from(r)
            + 33_039 * u32::from(g)
            + 6_416 * u32::from(b)
            + 4_112 * u32::from(a)
            + 32_768)
            >> 16;
        dst[0] = y as u8;
        dst[1] = 255 - a;
    }

    let stride = w * 2;
    for (pair, uv_row) in pixels
        .chunks_exact(stride)
        .zip(uv_plane.chunks_exact_mut(stride))
    {
        let (top, bot) = pair.split_at(w);
        for ((t, b), dst) in top
            .as_chunks::<2>()
            .0
            .iter()
            .zip(bot.as_chunks::<2>().0)
            .zip(uv_row.as_chunks_mut::<4>().0)
        {
            let rs =
                i32::from(t[0][0]) + i32::from(t[1][0]) + i32::from(b[0][0]) + i32::from(b[1][0]);
            let gs =
                i32::from(t[0][1]) + i32::from(t[1][1]) + i32::from(b[0][1]) + i32::from(b[1][1]);
            let bs =
                i32::from(t[0][2]) + i32::from(t[1][2]) + i32::from(b[0][2]) + i32::from(b[1][2]);
            let a_sum =
                u16::from(t[0][3]) + u16::from(t[1][3]) + u16::from(b[0][3]) + u16::from(b[1][3]);
            let inv_a = 255 - ((a_sum + 2) >> 2) as u8;
            let u =
                ((-9_714 * rs - 19_070 * gs + 28_784 * bs + UV_BIAS) >> 18).clamp(16, 240) as u8;
            let v = ((28_784 * rs - 24_103 * gs - 4_681 * bs + UV_BIAS) >> 18).clamp(16, 240) as u8;
            dst[0] = u;
            dst[1] = inv_a;
            dst[2] = v;
            dst[3] = inv_a;
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn white_black_transparent_and_reuse() {
        let mut out = vec![77; 20];
        pack(&[[255, 255, 255, 255]; 4], 2, 2, &mut out).unwrap();
        assert_eq!(out, [235, 0, 235, 0, 235, 0, 235, 0, 128, 0, 128, 0]);

        pack(&[[0, 0, 0, 255]; 4], 2, 2, &mut out).unwrap();
        assert_eq!(out, [16, 0, 16, 0, 16, 0, 16, 0, 128, 0, 128, 0]);

        pack(&[[0, 0, 0, 0]; 4], 2, 2, &mut out).unwrap();
        assert_eq!(out, [0, 255, 0, 255, 0, 255, 0, 255, 128, 255, 128, 255]);
    }

    #[test]
    fn primary_colors_bt601_limited() {
        let mut out = Vec::new();
        pack(&[[255, 0, 0, 255]; 4], 2, 2, &mut out).unwrap();
        assert_eq!(out, [81, 0, 81, 0, 81, 0, 81, 0, 90, 0, 240, 0]);

        pack(&[[0, 255, 0, 255]; 4], 2, 2, &mut out).unwrap();
        assert_eq!(out, [145, 0, 145, 0, 145, 0, 145, 0, 54, 0, 34, 0]);

        pack(&[[0, 0, 255, 255]; 4], 2, 2, &mut out).unwrap();
        assert_eq!(out, [41, 0, 41, 0, 41, 0, 41, 0, 240, 0, 110, 0]);
    }

    #[test]
    fn translucent_and_subsampled_mix() {
        let mut out = Vec::new();
        pack(&[[128, 0, 0, 128]; 4], 2, 2, &mut out).unwrap();
        assert_eq!(
            out,
            [41, 127, 41, 127, 41, 127, 41, 127, 109, 127, 184, 127]
        );

        let mix = [
            [255, 255, 255, 255],
            [0, 0, 0, 0],
            [0, 0, 0, 0],
            [255, 255, 255, 255],
        ];
        pack(&mix, 2, 2, &mut out).unwrap();
        assert_eq!(out, [235, 0, 0, 255, 0, 255, 235, 0, 128, 127, 128, 127]);
    }

    #[test]
    fn invalid_inputs_rejected() {
        let mut out = vec![42];
        assert!(pack(&[], 0, 2, &mut out).is_err());
        assert!(pack(&[], 2, 0, &mut out).is_err());
        assert!(pack(&[[0; 4]; 6], 3, 2, &mut out).is_err());
        assert!(pack(&[[0; 4]; 6], 2, 3, &mut out).is_err());
        assert!(pack(&[], MAX_DIM + 2, 2, &mut out).is_err());
        assert!(pack(&[[0; 4]; 3], 2, 2, &mut out).is_err());
        assert_eq!(out, [42]);
    }
}
