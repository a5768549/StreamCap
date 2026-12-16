//! Multi-engine routing for the desktop and CLI. Never search recording
//! directories for the native executable. Only publish after the same timeline
//! checks and source signature checks as the regular segment path.
use super::{
    engine_policy::{self, Backend},
    ffmpeg::Encoder,
    process::{capture, check, encode},
    timeline, Request, Source,
};
use anyhow::{bail, ensure, Context, Result};
use parking_lot::Mutex;
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::LazyLock,
    time::{Duration, Instant},
};
use tempfile::TempDir;

pub(super) fn eligible(req: &Request, s: Source) -> bool {
    matches!(
        req.mode.as_str(),
        "chat_plain" | "chat_image" | "chat" | "chat_fx"
    ) && s.native_fps.is_some()
        && s.fps == 30
        && s.audio
        && (s.yuv420p || s.jpeg420)
        && s.width.is_multiple_of(2)
        && s.height.is_multiple_of(2)
        && s.width.min(s.height) >= 320
        && s.width.max(s.height) <= 1920
        && s.seconds >= 1.0
}
fn native_exe() -> Result<PathBuf> {
    // Skip an entire native preflight pass on non-NVIDIA PCs.
    #[cfg(windows)]
    {
        let dir = PathBuf::from(std::env::var_os("SystemRoot").context("no Windows directory")?)
            .join("System32");
        ensure!(
            ["nvcuda.dll", "nvcuvid.dll", "nvEncodeAPI64.dll"]
                .iter()
                .all(|n| dir.join(n).is_file()),
            "NVIDIA driver unavailable"
        );
    }
    let path = std::env::current_exe()?
        .with_file_name(format!("StreamCap-NV30{}", std::env::consts::EXE_SUFFIX));
    ensure!(path.is_file(), "NV30 companion is missing");
    Ok(path)
}
fn native_cmd(req: &Request, s: Source, dst: &Path) -> Result<Command> {
    ensure!(
        eligible(req, s),
        "NV30 requires chat, H.264/AAC FLV and a 30 fps output"
    );
    let mut cmd = Command::new(native_exe()?);
    cmd.arg(&req.video)
        .arg(dst)
        .arg(s.native_fps.unwrap().to_string());
    let xml = req.video.with_extension("xml");
    if req.mode == "chat_plain" {
        cmd.arg("--xml").arg(xml);
    } else {
        let path = dst.with_file_name("captions.scr1");
        crate::captions::rich::prepare(
            &xml,
            &path,
            &req.mode,
            s.width,
            s.height,
            s.seconds,
            req.allow_asset_download,
            &req.stop,
        )?;
        cmd.arg("--rich").arg(path);
    }
    cmd.args(["--kbps", "2000", "--frames"])
        .arg(((s.seconds * 30.0).round() as u64).to_string());
    Ok(cmd)
}
fn native(
    req: &Request,
    s: Source,
    progress: &(dyn Fn(&str, f64) + Sync),
) -> Result<(TempDir, PathBuf)> {
    let dir = tempfile::Builder::new()
        .prefix("nv30-")
        .tempdir_in(&req.output)?;
    let dst = dir.path().join("video.mp4");
    let mut cmd = native_cmd(req, s, &dst)?;
    progress("NV30", 3.0);
    encode(&mut cmd, &req.stop, false, &|time| {
        progress("NV30", 3.0 + 95.0 * (time / s.seconds).clamp(0.0, 1.0))
    })?;
    timeline::validate(req, &dst, s, s.seconds)?;
    Ok((dir, dst))
}
fn publish(req: &Request, temp: &Path, out: &Path) -> Result<()> {
    if req.force {
        fs::rename(temp, out)?;
    } else {
        // Same volume as the destination, including removable drives that
        // do not support hard links. Never replace an existing output.
        tempfile::TempPath::try_from_path(temp.to_owned())?.persist_noclobber(out)?;
    }
    Ok(())
}

// Scores live only in this process; a changed FFmpeg or NV30 binary invalidates
// them. CPU is kept as a last resort, not ranked against dedicated hardware.
type Scores = Vec<(Backend, u64)>;
static SCORES: LazyLock<Mutex<HashMap<String, Scores>>> = LazyLock::new(Default::default);
fn key(req: &Request, s: Source) -> String {
    let native = native_exe().ok().and_then(|p| super::stamp(&p).ok());
    format!(
        "{:?}|{:?}|{:?}|{}x{}|{:?}|{}|{}",
        req.ffmpeg,
        super::stamp(&req.ffmpeg).ok(),
        native,
        s.width,
        s.height,
        s.native_fps,
        s.jpeg420,
        req.mode
    )
}
fn trial(req: &Request, s: Source, b: Backend, work: &Path, ass: &Path) -> Result<u64> {
    let dst = work.join(format!("{}.mp4", b.name()));
    let mut cmd = if let Some(codec) = b.codec() {
        let mut cmd = Command::new(&req.ffmpeg);
        cmd.current_dir(work)
            .args([
                "-v",
                "error",
                "-nostdin",
                "-n",
                "-threads",
                "4",
                "-filter_complex_threads",
                "4",
                "-i",
            ])
            .arg(&req.video);
        if let Some(graph) = super::plain_cache::prepare(ass, s, s.seconds) {
            cmd.args(["-filter_complex", &graph, "-map", "[vout]"]);
        } else {
            cmd.args([
                "-vf",
                "fps=30:start_time=0:eof_action=pass,ass=captions.ass",
                "-map",
                "0:v:0",
            ]);
        }
        super::ffmpeg::output(&mut cmd, codec, s.yuv420p, s.seconds, true, &dst);
        cmd
    } else {
        native_cmd(req, s, &dst)?
    };
    let t = Instant::now();
    capture(&mut cmd, &req.stop, Duration::from_secs(40))?;
    let micros = t.elapsed().as_micros() as u64;
    timeline::validate(req, &dst, s, s.seconds)?;
    // Decode the complete sample and check the caption band for signal.
    // This is a sanity check, not proof of typography fidelity.
    let mut decode = Command::new(&req.ffmpeg);
    decode.args(["-v","error","-xerror","-nostdin","-threads","2","-filter_threads","1","-i"]).arg(&dst)
        .args(["-vf","crop=180:56:40:ih-116,signalstats,metadata=mode=print:key=lavfi.signalstats.YMAX:file=-","-f","null","-"]);
    let log = capture(&mut decode, &req.stop, Duration::from_secs(25))?;
    let lumas: Vec<_> = log
        .lines()
        .filter_map(|l| {
            l.strip_prefix("lavfi.signalstats.YMAX=")?
                .trim()
                .parse::<f64>()
                .ok()
        })
        .collect();
    ensure!(
        lumas.len() == (30.0 * s.seconds).round() as usize && lumas.iter().any(|v| *v > 160.0),
        "invalid probe frame count or luma"
    );
    Ok(micros)
}
fn calibrate(req: &Request, s: Source) -> Result<Scores> {
    let dir = tempfile::Builder::new()
        .prefix("engine-trial-")
        .tempdir_in(&req.processing)?;
    let work = dir.path();
    let video = work.join("trial.flv");
    let mut make = Command::new(&req.ffmpeg);
    make.args(["-v", "error", "-nostdin", "-n", "-i"])
        .arg(&req.video)
        .args(["-t", "8", "-map", "0:v:0", "-map", "0:a:0", "-c", "copy"])
        .arg(&video);
    capture(&mut make, &req.stop, Duration::from_secs(20))?;
    let q = Request {
        video,
        ffmpeg: req.ffmpeg.clone(),
        ffprobe: req.ffprobe.clone(),
        processing: work.into(),
        output: work.into(),
        mode: "chat_plain".into(),
        engine: "compat".into(),
        force: false,
        show_ffmpeg_console: false,
        allow_asset_download: false,
        stop: req.stop.child_token(),
    };
    let sample = timeline::inspect(&q)?;
    ensure!(
        sample.seconds >= 1.0
            && sample.seconds < 10.0
            && sample.fps == 30
            && sample.width == s.width
            && sample.height == s.height,
        "invalid timing for calibration"
    );
    let xml = q.video.with_extension("xml");
    let ass = work.join("captions.ass");
    fs::write(
        &xml,
        "<i><d p=\"0\">StreamCap 123 測試</d><d p=\"1.50\">ABC</d></i>",
    )?;
    crate::captions::generate_full_with_options(
        &xml,
        &ass,
        s.width,
        s.height,
        "chat_plain",
        sample.seconds,
        false,
    )?;
    let mut scores = Vec::new();
    for b in [
        Backend::Native,
        Backend::Nvenc,
        Backend::Qsv,
        Backend::Amf,
        Backend::Cpu,
    ] {
        check(&req.stop)?;
        match trial(&q, sample, b, work, &ass) {
            Ok(us) => {
                tracing::info!("Engine trial {}: {} us", b.name(), us);
                scores.push((b, us));
            }
            Err(e) => {
                check(&req.stop)?;
                tracing::warn!("Engine trial {} rejected: {e:#}", b.name());
            }
        }
    }
    ensure!(!scores.is_empty(), "no engine passed calibration");
    Ok(scores)
}

pub(super) enum Route {
    Done,
    Compat(Encoder),
}
pub(super) fn choose(
    req: &Request,
    s: Source,
    out: &Path,
    stem: &str,
    signature: &str,
    progress: &(dyn Fn(&str, f64) + Sync),
) -> Result<Route> {
    let pref = req.engine.as_str();
    let auto = matches!(pref, "auto" | "benchmark");
    let can_native = eligible(req, s) && native_exe().is_ok();
    // A successful static export would silently lose gift events. Keep the
    // previous output and offer the user an explicit static style instead.
    if req.mode == "chat_fx" {
        ensure!(
            matches!(pref, "auto" | "native") && can_native,
            "動態貼圖與禮物需要 NV30、相容 NVIDIA 驅動及 H.264/AAC FLV；可改選靜態聊天室（圖標）"
        );
    }
    if pref == "compat" || (auto && !eligible(req, s)) {
        return Ok(Route::Compat(Encoder::detect(req)?));
    }
    let cache_key = key(req, s);
    ensure!(
        pref != "benchmark" || req.mode == "chat_plain",
        "benchmark supports plain chat only"
    );
    if pref == "benchmark" {
        progress("Benchmark", 1.5);
        match calibrate(req, s) {
            Ok(scores) => {
                let mut cache = SCORES.lock();
                if cache.len() >= 16 {
                    cache.clear();
                }
                cache.insert(cache_key.clone(), scores);
            }
            Err(e) => {
                SCORES.lock().remove(&cache_key);
                check(&req.stop)?;
                tracing::warn!("Calibration failed, restoring automatic detection: {e:#}");
            }
        }
    }
    let scores = SCORES.lock().get(&cache_key).cloned();
    let choices = if auto {
        match &scores {
            Some(v) => engine_policy::order("auto", can_native, v).unwrap_or_default(),
            None => {
                if can_native {
                    vec![Backend::Native]
                } else {
                    vec![]
                }
            }
        }
    } else {
        let b = Backend::from_name(pref).context("unknown engine")?;
        ensure!(
            b != Backend::Native || can_native,
            "NV30 unavailable: use a supported chat style, H.264/AAC FLV and the bundled helper"
        );
        vec![b]
    };
    if choices.first() == Some(&Backend::Native) {
        tracing::info!("Using native NV30 for entire recording");
        match native(req, s, progress) {
            Ok((_dir, path)) => {
                check(&req.stop)?;
                ensure!(
                    super::signature(req, stem, s)? == signature,
                    "source changed during native output"
                );
                publish(req, &path, out)?;
                progress("NV30", 100.0);
                return Ok(Route::Done);
            }
            Err(e) => {
                check(&req.stop)?;
                if !auto || req.mode == "chat_fx" {
                    bail!("NV30: {e:#}");
                }
                ensure!(
                    super::signature(req, stem, s)? == signature,
                    "source changed during native output"
                );
                tracing::warn!("NV30 failed validation or encoding; reverting to FFmpeg: {e:#}");
                progress("FFmpeg", 3.0);
            }
        }
    }
    let codecs: Vec<_> = choices.into_iter().filter_map(Backend::codec).collect();
    if !codecs.is_empty() {
        return Ok(Route::Compat(Encoder::selected(codecs)));
    }
    if scores.is_some() {
        SCORES.lock().remove(&cache_key);
    }
    Ok(Route::Compat(Encoder::detect(req)?))
}
