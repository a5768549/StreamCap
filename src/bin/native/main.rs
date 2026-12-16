//! Offline prototype. The executable neither starts FFmpeg nor links libav*.
mod avc;
mod flv;
mod mp4;
mod stsd;
use anyhow::{ensure, Context, Result};
use flv::Tag;
use std::{
    fs::File,
    io::{BufReader, BufWriter, Write},
    path::{Path, PathBuf},
    time::Instant,
};

fn remux(input: &Path, output: &Path) -> Result<()> {
    let started = Instant::now();
    ensure!(
        output
            .extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("mp4")),
        "output must be .mp4"
    );
    ensure!(!output.try_exists()?, "refusing to replace existing output");
    let file = File::open(input)?;
    let before = file.metadata()?;
    ensure!(before.is_file(), "not a regular file");
    let parent = output
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut stage = tempfile::Builder::new()
        .prefix(".sc-remux-")
        .tempfile_in(parent)?;
    let mut writer = BufWriter::with_capacity(1024 * 1024, stage.as_file_mut());
    let mut pos = mp4::start(&mut writer)?;
    let mut video = mp4::Track::default();
    let mut audio = mp4::Track::default();
    let mut config = Vec::new();
    let mut parsed = None;
    flv::demux(BufReader::with_capacity(1024 * 1024, &file), |tag| {
        let data = match tag {
            Tag::Avcc(bytes) => {
                video.configure(bytes)?;
                if config.is_empty() {
                    config.extend_from_slice(bytes);
                }
                return Ok(());
            }
            Tag::Asc(bytes) => {
                stsd::aac_config(bytes)?;
                return audio.configure(bytes);
            }
            Tag::Video {
                dts,
                cts,
                key,
                data,
            } => {
                if parsed.is_none() {
                    parsed = Some(avc::parse_avcc(&config)?);
                }
                let idr = avc::validate_au(parsed.as_ref().unwrap(), data)?;
                ensure!(key == idr, "ambiguous sync sample at {dts} ms");
                video.add(dts, Some((cts, idr)), data.len(), pos)?;
                data
            }
            Tag::Audio { dts, data } => {
                audio.add(dts, None, data.len(), pos)?;
                data
            }
        };
        writer.write_all(data)?;
        pos += data.len() as u64;
        Ok(())
    })?;
    let dims = parsed.context("no AVC stream")?.dims;
    let duration = mp4::finish(&mut writer, &video, &audio, dims, pos)?;
    drop(writer);
    let after = file.metadata()?;
    ensure!(
        before.len() == after.len() && before.modified()? == after.modified()?,
        "input changed while reading"
    );
    stage.persist_noclobber(output)?;
    println!(
        "{}",
        serde_json::json!({"video_packets":video.len(),"audio_packets":audio.len(),"width":dims.0,"height":dims.1,"duration_ms":duration,"elapsed_ms":started.elapsed().as_millis(),"media_bytes":pos-48})
    );
    Ok(())
}
fn main() -> Result<()> {
    let args: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    ensure!(
        args.len() == 2,
        "usage: native.exe INPUT.flv NEW.mp4 (H.264/AAC-LC, no burn-in)"
    );
    remux(&args[0], &args[1])
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn refuses_bad_sources_and_existing_output() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let src = tmp.path().join("source.flv");
        let dst = tmp.path().join("result.mp4");
        std::fs::write(&src, b"FLV\x01\x05\0\0\0\x09\0\0\0\0\x09")?;
        assert!(remux(&src, &dst).is_err());
        assert!(!dst.exists());
        std::fs::write(&dst, b"original")?;
        assert!(remux(&src, &dst).is_err());
        assert_eq!(std::fs::read(&dst)?, b"original");
        assert_eq!(std::fs::read_dir(tmp.path())?.count(), 2);
        Ok(())
    }
}
