//! Blocking, resumable FFmpeg renderer. Call from a blocking task, not the UI thread.
mod engine_policy;
mod engines;
mod ffmpeg;
mod plain_cache;
mod process;
mod timeline;
#[cfg(windows)]
mod windows;

use anyhow::{bail, ensure, Context, Result};
use ffmpeg::Encoder;
use parking_lot::Mutex;
use process::check;
use sha2::{Digest, Sha256};
use std::{
    fs::{self, OpenOptions},
    io::Write,
    path::{absolute, Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
    thread,
};
use tempfile::{NamedTempFile, TempPath};
use timeline::Source;
use tokio_util::sync::CancellationToken;

pub struct Request {
    pub video: PathBuf,
    pub processing: PathBuf,
    pub output: PathBuf,
    pub ffmpeg: PathBuf,
    pub ffprobe: PathBuf,
    pub mode: String,
    pub engine: String,
    pub force: bool,
    pub show_ffmpeg_console: bool,
    pub allow_asset_download: bool,
    pub stop: CancellationToken,
}

const WINDOW: f64 = 90.0;
const WORKERS: usize = 2;

struct Segment {
    index: usize,
    start: f64,
    seconds: f64,
    file: PathBuf,
    checkpoint: PathBuf,
}

fn plan(req: &Request, stem: &str, seconds: f64) -> Vec<Segment> {
    // AAC can start just before video. A final frame extending a few ms
    // past the cut can have its PTS *before* the cut, so seeking there
    // decodes no frames. Keep that sliver in the preceding segment.
    let count = (((seconds - 0.15) / WINDOW).ceil() as usize).max(1);
    (0..count)
        .map(|index| {
            let start = index as f64 * WINDOW;
            let name = format!("{stem}_danmu_{:02}", index + 1);
            Segment {
                index,
                start,
                seconds: if index + 1 == count {
                    seconds - start
                } else {
                    WINDOW
                },
                file: req.output.join(format!("{name}.mp4")),
                checkpoint: req
                    .processing
                    .join(format!("seg-{:02}.checkpoint", index + 1)),
            }
        })
        .collect()
}

fn stamp(path: &Path) -> Result<String> {
    let m = path.metadata()?;
    Ok(format!("{}:{:?}", m.len(), m.modified()?))
}

// Match the recording *and* captions, not just coincidentally similar lengths.
fn signature(req: &Request, stem: &str, source: Source) -> Result<String> {
    let xml = req.video.with_extension("xml");
    let side = req.video.with_file_name(format!("{stem}_all.xml"));
    let extra = if matches!(req.mode.as_str(), "chat_image" | "chat_fx") && side.try_exists()? {
        stamp(&side)?
    } else {
        String::new()
    };
    let key = format!(
        "rust-burn-v2:{:?}:{}:{}:{}:{}:{source:?}:{WINDOW}:download={}",
        req.video,
        stamp(&req.video)?,
        stamp(&xml)?,
        extra,
        req.mode,
        req.allow_asset_download && !crate::captions::assets::env_offline_assets()
    );
    let key = if plain_cache::enabled(req, source) {
        format!("{key}:static-chat-v1")
    } else {
        key
    };
    let key = if req.mode == "chat_fx" {
        let gifts = req.video.with_file_name(format!("{stem}_gift.xml"));
        if gifts.try_exists()? {
            format!("{key}:gifts={}", stamp(&gifts)?)
        } else {
            key
        }
    } else {
        key
    };
    let key = format!("{key}:engine={}", req.engine);
    Ok(format!("{:x}", Sha256::digest(key.as_bytes())))
}

impl Segment {
    #[cfg(test)]
    fn marker(&self, key: &str) -> Result<String> {
        Ok(format!("{key}:{}:{}", self.index, stamp(&self.file)?))
    }

    #[cfg(test)]
    fn reusable(&self, req: &Request, source: Source, key: &str) -> bool {
        self.reusable_duration(req, source, key).is_some()
    }

    fn reusable_duration(&self, req: &Request, source: Source, key: &str) -> Option<(f64, String)> {
        if req.force || !self.file.is_file() {
            return None;
        }
        let file_stamp = stamp(&self.file).ok()?;
        let marker = format!("{key}:{}:{file_stamp}", self.index);
        if fs::read_to_string(&self.checkpoint).ok().as_ref() != Some(&marker) {
            return None;
        }
        match timeline::validate(req, &self.file, source, self.seconds) {
            Ok(actual) => Some((actual, file_stamp)),
            Err(e) => {
                tracing::warn!("Rejected cached segment {}: {e:#}", self.index + 1);
                None
            }
        }
    }

    fn save(&self, staged: TempPath, key: &str) -> Result<String> {
        staged.persist(&self.file)?;
        let file_stamp = stamp(&self.file)?;
        let marker_text = format!("{key}:{}:{file_stamp}", self.index);
        let mut marker = NamedTempFile::new_in(
            self.checkpoint
                .parent()
                .context("invalid checkpoint path")?,
        )?;
        marker.write_all(marker_text.as_bytes())?;
        marker.persist(&self.checkpoint)?;
        Ok(file_stamp)
    }
}

fn staging(req: &Request) -> Result<TempPath> {
    // Keep staging and destination on one volume. Unique names and TempPath
    // cleanup leave pre-existing output untouched on errors and cancellation.
    Ok(tempfile::Builder::new()
        .prefix("burn-")
        .suffix(".rendering.mp4")
        .tempfile_in(&req.output)?
        .into_temp_path())
}

struct Batch<'a> {
    req: &'a Request,
    source: Source,
    key: &'a str,
    encoder: Encoder,
    progress: &'a (dyn Fn(&str, f64) + Sync),
    rendered: Mutex<Vec<f64>>,
    validated: Mutex<Vec<Option<(f64, String)>>>,
}

impl Batch<'_> {
    fn report(&self, part: &Segment, seconds: f64) {
        let mut times = self.rendered.lock();
        // Retries and parallel, out-of-order workers must never rewind or
        // over-count progress. Reserve the final 2% for merge and verification.
        times[part.index] = times[part.index].max(seconds.min(part.seconds));
        let pct = times.iter().sum::<f64>() / self.source.seconds;
        (self.progress)(self.encoder.label(), 3.0 + 95.0 * pct.min(1.0));
    }

    fn one(&self, part: &Segment) -> Result<()> {
        let req = self.req;
        let verified = if let Some(cached) = part.reusable_duration(req, self.source, self.key) {
            cached
        } else {
            check(&req.stop)?;
            let work = tempfile::Builder::new()
                .prefix("segment-")
                .tempdir_in(&req.processing)?;
            let mut saved = None;
            for attempt in 1..=2 {
                let staged = staging(req)?;
                let codec = self.encoder.burn(
                    req,
                    self.source,
                    part,
                    work.path(),
                    &staged,
                    attempt == 1,
                    &|t| self.report(part, t.min(part.seconds * 0.99)),
                )?;
                match timeline::validate(req, &staged, self.source, part.seconds) {
                    Ok(actual) => {
                        check(&req.stop)?;
                        let file_stamp = part.save(staged, self.key)?;
                        tracing::info!(
                            "Segment {} verified: {:.3}s ({codec})",
                            part.index + 1,
                            part.seconds
                        );
                        saved = Some((actual, file_stamp));
                        break;
                    }
                    Err(err) => {
                        check(&req.stop)?;
                        if attempt == 2 {
                            return Err(err.context("incomplete segment output after retry"));
                        }
                        tracing::warn!("Segment {} incomplete; retrying: {err:#}", part.index + 1);
                    }
                }
            }
            saved.context("missing verified segment")?
        };
        self.validated.lock()[part.index] = Some(verified);
        self.report(part, part.seconds);
        Ok(())
    }

    fn run(&self, parts: &[Segment]) -> Result<()> {
        let next = AtomicUsize::new(0);
        let first_error = Mutex::new(None);
        thread::scope(|scope| {
            for _ in 0..WORKERS.min(parts.len()) {
                scope.spawn(|| {
                    while !self.req.stop.is_cancelled() {
                        let Some(part) = parts.get(next.fetch_add(1, Ordering::Relaxed)) else {
                            break;
                        };
                        if let Err(err) = self.one(part) {
                            first_error.lock().get_or_insert_with(|| {
                                err.context(format!(
                                    "segment {} of {}",
                                    part.index + 1,
                                    parts.len()
                                ))
                            });
                            self.req.stop.cancel(); // child token only: cancel sibling, not application
                            break;
                        }
                    }
                });
            }
        });
        if let Some(error) = first_error.into_inner() {
            return Err(error);
        }
        check(&self.req.stop)
    }
}

fn concat_entry(path: &Path, duration: f64) -> Result<String> {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .context("invalid segment name")?;
    ensure!(!name.contains(['\n', '\r']), "invalid segment name");
    let escaped = name.replace('\'', "'\\''");
    Ok(format!("file './{escaped}'\nduration {duration:.6}\n"))
}

fn merge(
    req: &Request,
    parts: &[Segment],
    validated: &[Option<(f64, String)>],
    source: Source,
    progress: &dyn Fn(&str, f64),
) -> Result<TempPath> {
    let mut list = NamedTempFile::new_in(&req.output)?;
    let mut total = 0.0;
    for part in parts {
        // Reuse the duration already verified by timeline::validate in Batch::one()
        // when the segment file metadata is unchanged; re-probe if anything altered it.
        let duration = match validated.get(part.index).and_then(Option::as_ref) {
            Some((dur, expected_stamp))
                if stamp(&part.file).ok().as_ref() == Some(expected_stamp) =>
            {
                *dur
            }
            _ => timeline::validate(req, &part.file, source, part.seconds)
                .with_context(|| format!("pre-merge segment {}", part.index + 1))?,
        };
        total += duration;
        list.write_all(concat_entry(&part.file, duration)?.as_bytes())?;
    }
    ensure!(
        (total - source.seconds).abs() < 0.5 / source.fps as f64,
        "segments cover {total:.6}s, source spans {:.6}s",
        source.seconds
    );
    list.flush()?;
    let list = list.into_temp_path();
    let mut high = 98.0_f64;
    for copy in [true, false] {
        let staged = staging(req)?;
        let result = ffmpeg::concat(req, &list, &staged, copy, &|t| {
            progress(
                "concat",
                high.max(98.0 + 1.9 * (t / source.seconds).clamp(0.0, 1.0)),
            )
        })
        .and_then(|_| timeline::validate(req, &staged, source, source.seconds));
        check(&req.stop)?;
        match result {
            Ok(actual) => {
                ensure!(
                    (actual - total).abs() < 0.5 / source.fps as f64,
                    "merged video {actual:.6}s differs from parts {total:.6}s"
                );
                return Ok(staged);
            }
            Err(err) if copy => {
                tracing::warn!("Concat copy failed; re-encoding: {err:#}");
                high = 99.9;
            }
            Err(err) => return Err(err.context("concat failed")),
        }
    }
    bail!("concat failed")
}

pub fn render(mut req: Request, progress: impl Fn(&str, f64) + Sync) -> Result<PathBuf> {
    req.stop = req.stop.child_token();
    check(&req.stop)?;
    progress("prepare", 0.0);
    for path in [&mut req.video, &mut req.processing, &mut req.output] {
        *path = absolute(&*path)?;
    }
    for path in [&mut req.ffmpeg, &mut req.ffprobe] {
        if path.components().count() > 1 {
            *path = absolute(&*path)?;
        }
    }
    let stem = req
        .video
        .file_stem()
        .and_then(|s| s.to_str())
        .context("invalid recording name")?;
    let out = req.output.join(format!("{stem}_danmu.mp4"));
    fs::create_dir_all(&req.processing)?;
    fs::create_dir_all(&req.output)?;
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(req.processing.join("render.lock"))?;
    fs2::FileExt::try_lock_exclusive(&lock).context("already rendering")?;
    ensure!(req.force || !out.try_exists()?, "exists");
    let source = timeline::inspect(&req)?;
    let key = signature(&req, stem, source)?;
    progress("prepare", 1.0);
    crate::captions::generate_full_with_options(
        &req.video.with_extension("xml"),
        &req.processing.join(format!("{stem}.ass")),
        source.width,
        source.height,
        &req.mode,
        source.seconds,
        req.allow_asset_download,
    )?;
    check(&req.stop)?;
    let parts = plan(&req, stem, source.seconds);
    // Resume existing 90-second checkpoints instead of throwing away completed work.
    let resume = !req.force
        && req.mode != "chat_fx"
        && req.engine == "auto"
        && parts
            .iter()
            .any(|p| p.checkpoint.is_file() && p.file.is_file());
    let encoder = if resume {
        Encoder::detect(&req)?
    } else {
        match engines::choose(&req, source, &out, stem, &key, &progress)? {
            engines::Route::Done => return Ok(out),
            engines::Route::Compat(enc) => enc,
        }
    };
    progress(encoder.label(), 2.0);
    let batch = Batch {
        req: &req,
        source,
        key: &key,
        encoder,
        progress: &progress,
        rendered: Mutex::new(vec![0.0; parts.len()]),
        validated: Mutex::new(vec![None; parts.len()]),
    };
    progress("render", 3.0);
    batch.run(&parts)?;
    let validated = batch.validated.into_inner();
    progress("concat", 98.0);
    check(&req.stop)?;
    let merged = if parts.len() > 1 {
        Some(merge(&req, &parts, &validated, source, &progress)?)
    } else {
        None
    };
    check(&req.stop)?;
    ensure!(
        key == signature(&req, stem, source)?,
        "source recording or captions changed during rendering"
    );
    if let Some(staged) = merged {
        if req.force {
            staged.persist(&out)?;
        } else {
            staged.persist_noclobber(&out)?;
        }
    } else if req.force {
        fs::rename(&parts[0].file, &out)?;
    } else {
        // Prefer a no-clobber publish, even on filesystems without hard links.
        let staged = staging(&req)?;
        fs::rename(&parts[0].file, &staged)?;
        staged.persist_noclobber(&out)?;
    }
    // Only generated, verified segments are retired, and only after publish.
    for part in &parts {
        if parts.len() > 1 {
            let _ = fs::remove_file(&part.file);
        }
        let _ = fs::remove_file(&part.checkpoint);
    }
    progress("done", 100.0);
    Ok(out)
}

#[cfg(test)]
mod tests;
