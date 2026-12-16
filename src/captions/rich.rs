//! Bounded, file-local NV30 handoff. No URLs, asset paths, or external lookup
//! instructions travel to the GPU process. Each resized strip is stored once.
use super::{assets::Assets, layout::Bubble, source, Mode};
use anyhow::{ensure, Context, Result};
use std::{
    collections::HashMap,
    fs::File,
    io::{BufWriter, Write},
    path::{Path, PathBuf},
};

#[allow(clippy::too_many_arguments)]
pub(crate) fn prepare(
    xml: &Path,
    path: &Path,
    mode: &str,
    width: u32,
    height: u32,
    seconds: f64,
    allow_download: bool,
    stop: &tokio_util::sync::CancellationToken,
) -> Result<()> {
    let motion = mode == "chat_fx";
    let mode = match mode {
        "chat" => Mode::Chat,
        "chat_image" | "chat_fx" => Mode::Image,
        _ => anyhow::bail!("unsupported image chat mode"),
    };
    let rows = source::load(xml, mode)?;
    let end = rows.partition_point(|m| m.at < seconds);
    ensure!(end <= 200_000, "too many chat messages");
    let mut assets = Assets::new(xml, path, true, false)?;
    assets.native = true;
    let mut ids = HashMap::<PathBuf, u32>::new();
    let mut bytes = 0usize;
    let mut body = Vec::new();
    let mut writer = BufWriter::new(File::create_new(path)?);
    writer.write_all(if motion { b"SCR2" } else { b"SCR1" })?;
    for n in [width, height, end as u32] {
        writer.write_all(&n.to_le_bytes())?;
    }
    let mut counts = [0u32; 3];
    for row in &rows[..end] {
        ensure!(!stop.is_cancelled(), "cancelled");
        ensure!(row.text.len() + row.user.len() <= 8192, "chat row too long");
        let b = Bubble::new(row, mode, width as i32, &mut assets)?;
        ensure!(
            b.pictures.len() <= 256 && b.text.len() <= 32768,
            "oversize chat layout"
        );
        let at = (row.at.max(0.0) * 30.0 - 1e-7).ceil() as u32;
        for v in [
            at,
            b.width.try_into()?,
            b.height.try_into()?,
            b.offset.try_into()?,
            b.text.len() as u32,
            b.pictures.len() as u32,
        ] {
            body.extend_from_slice(&v.to_le_bytes());
        }
        body.extend_from_slice(b.text.as_bytes());
        for (img, x, y) in b.pictures {
            let idx = if let Some(&idx) = ids.get(&img.path) {
                idx
            } else {
                let pixels = img.pixels.as_deref().context("missing native RGBA")?;
                bytes += pixels.len();
                ensure!(
                    bytes <= 96 * 1024 * 1024 && ids.len() < 16384,
                    "image cache budget exceeded"
                );
                for n in [img.width, img.height] {
                    writer.write_all(&n.to_le_bytes())?;
                }
                writer.write_all(pixels)?;
                let idx = ids.len() as u32;
                ids.insert(img.path, idx);
                idx
            };
            counts[match img.height {
                32 => 0,
                36 => 1,
                48 => 2,
                _ => anyhow::bail!("unexpected image height"),
            }] += 1;
            for v in [idx, x.try_into()?, y.try_into()?] {
                body.extend_from_slice(&v.to_le_bytes());
            }
        }
        ensure!(body.len() <= 32 * 1024 * 1024, "chat plan budget exceeded");
    }
    writer.write_all(&0u32.to_le_bytes())?;
    writer.write_all(&body)?;
    if motion {
        super::effects::append(
            &mut writer,
            &rows[..end],
            &mut assets,
            xml,
            path,
            seconds,
            allow_download,
            stop,
        )?;
    }
    writer.flush()?;
    tracing::info!(
        "NV30 layout: {end} rows, {} unique sprites, {} badge strips, {} inline, {} standalone",
        ids.len(),
        counts[0],
        counts[1],
        counts[2]
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mixed_chat_deduplicates_and_preserves_literal_escapes() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let xml = dir.path().join("in.xml");
        let plan = dir.path().join("scene");
        std::fs::write(
            &xml,
            r"<i><d p='0.101' user='圖'>文[比心]後[比心]\i</d><d p='1' emoji_url='heart-gesture.png'></d></i>",
        )?;
        prepare(
            &xml,
            &plan,
            "chat_image",
            1080,
            1920,
            5.,
            false,
            &Default::default(),
        )?;
        let data = std::fs::read(plan)?;
        let mut buf = &data[4..];
        fn read(buf: &mut &[u8]) -> u32 {
            let (n, rest) = buf.split_at(4);
            *buf = rest;
            u32::from_le_bytes(n.try_into().unwrap())
        }
        assert_eq!(
            [read(&mut buf), read(&mut buf), read(&mut buf)],
            [1080, 1920, 2]
        );
        for height in [36, 48] {
            let w = read(&mut buf);
            assert_eq!(read(&mut buf), height);
            buf = &buf[(w * height * 4) as usize..];
        }
        assert_eq!(read(&mut buf), 0);
        assert_eq!(read(&mut buf), 4);
        buf = &buf[12..];
        let n = read(&mut buf) as usize;
        assert_eq!(read(&mut buf), 2);
        assert!(std::str::from_utf8(&buf[..n])?.ends_with(r"文\i後\i\\i"));
        assert!(!dir.path().join("assets").exists());
        Ok(())
    }
}
