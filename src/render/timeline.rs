use super::{
    process::{capture, check},
    Request,
};
use anyhow::{bail, ensure, Context, Result};
use serde_json::Value;
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::Path,
    process::Command,
    thread,
    time::{Duration, Instant},
};

#[derive(Debug, Clone, Copy)]
pub(super) struct Source {
    pub width: u32,
    pub height: u32,
    pub audio: bool,
    pub fps: u32,
    pub seconds: f64,
    pub yuv420p: bool,
    pub jpeg420: bool,
    pub native_fps: Option<u32>,
}

fn finite(n: &Value) -> Option<f64> {
    n.as_f64()
        .or_else(|| n.as_str()?.parse().ok())
        .filter(|x| x.is_finite())
}

fn rate(value: &Value) -> Option<f64> {
    let (n, d) = value.as_str()?.split_once('/')?;
    let rate = n.parse::<f64>().ok()? / d.parse::<f64>().ok()?;
    (rate.is_finite() && rate > 0.0).then_some(rate)
}

fn probe(req: &Request, path: &Path) -> Result<Value> {
    let output = capture(Command::new(&req.ffprobe).args([
        "-v", "error", "-show_entries",
        "stream=codec_type,codec_name,width,height,pix_fmt,start_time,duration,r_frame_rate,avg_frame_rate,nb_frames:format=start_time,duration",
        "-of", "json", "-i",
    ]).arg(path), &req.stop, Duration::from_secs(30))?;
    Ok(serde_json::from_str(&output)?)
}

fn streams(meta: &Value) -> Result<(&Value, Option<&Value>)> {
    let tracks = meta["streams"].as_array().context("missing streams")?;
    let video = tracks
        .iter()
        .find(|s| s["codec_type"] == "video")
        .context("missing video stream")?;
    Ok((video, tracks.iter().find(|s| s["codec_type"] == "audio")))
}

fn uint24(bytes: &[u8]) -> u32 {
    u32::from_be_bytes([0, bytes[0], bytes[1], bytes[2]])
}

// A scan starts mid-tag on large recordings. Check both the stream id and
// PreviousTagSize, and require a chain of tags before trusting a timestamp.
fn flv_pts(bytes: &[u8]) -> Option<f64> {
    let mut i = 0;
    let mut best = None;
    let mut run = 0;
    let mut highest = i64::MIN;
    while i + 15 <= bytes.len() {
        let h = &bytes[i..i + 11];
        let len = uint24(&h[1..]) as usize;
        let end = i + 11 + len;
        if !matches!(h[0], 8 | 9 | 18)
            || h[8..11] != [0, 0, 0]
            || end + 4 > bytes.len()
            || bytes[end..end + 4] != ((len + 11) as u32).to_be_bytes()
        {
            i += 1;
            run = 0;
            highest = i64::MIN;
            continue;
        }
        run += 1;
        let body = &bytes[i + 11..end];
        i = end + 4;
        if h[0] == 9 && body.len() >= 5 {
            let ts = uint24(&h[4..]) | ((h[7] as u32) << 24);
            // AVC/legacy HEVC: skip codec config and end sequences; CTS is
            // SIGNED int24. Enhanced FLV puts a FourCC before the optional CTS.
            let offset = if body[0] & 0x80 != 0 {
                match body[0] & 15 {
                    1 if body.len() >= 8 && matches!(&body[1..5], b"hvc1" | b"avc1") => Some(5),
                    1 | 3 => Some(0),
                    _ => None,
                }
            } else if matches!(body[0] & 15, 7 | 12) {
                (body[1] == 1).then_some(2)
            } else {
                Some(0)
            };
            if let Some(offset) = offset {
                let cts = if offset == 0 {
                    0
                } else {
                    ((uint24(&body[offset..]) << 8) as i32) >> 8
                };
                highest = highest.max(i64::from(ts) + i64::from(cts));
            }
        }
        if run >= 3 && highest >= 0 {
            best = Some(highest as f64 / 1000.0);
        }
    }
    best
}

fn flv_tail(path: &Path) -> Result<Option<f64>> {
    let mut file = File::open(path)?;
    let total = file.metadata()?.len();
    for limit in [256 * 1024_u64, 1024 * 1024, 8 * 1024 * 1024] {
        let size = total.min(limit);
        file.seek(SeekFrom::End(-(size as i64)))?;
        let mut buf = vec![0; size as usize];
        file.read_exact(&mut buf)?;
        if let Some(pts) = flv_pts(&buf) {
            return Ok(Some(pts));
        }
        if size == total {
            break;
        }
    }
    Ok(None)
}

fn scan_end(req: &Request, hint: f64, frame: f64) -> Result<f64> {
    let deadline = Instant::now() + Duration::from_secs(45);
    let mut start = (hint - 120.0).max(0.0);
    loop {
        let budget = deadline
            .saturating_duration_since(Instant::now())
            .min(Duration::from_secs(30));
        ensure!(
            !budget.is_zero(),
            "video packet tail exceeded total time budget"
        );
        let mut cmd = Command::new(&req.ffprobe);
        cmd.args(["-v", "error", "-select_streams", "v:0"]);
        if start > 0.0 {
            cmd.arg("-read_intervals").arg(format!("{start:.3}%"));
        }
        cmd.args([
            "-show_entries",
            "packet=pts_time,duration_time",
            "-of",
            "csv=p=0",
            "-i",
        ])
        .arg(&req.video);
        let text = capture(&mut cmd, &req.stop, budget)?;
        let mut end = f64::NEG_INFINITY;
        for line in text.lines() {
            let mut fields = line.split(',');
            let Some(pts) = fields
                .next()
                .and_then(|s| s.parse::<f64>().ok())
                .filter(|s| s.is_finite())
            else {
                continue;
            };
            let step = fields
                .next()
                .and_then(|s| s.parse::<f64>().ok())
                .filter(|s| s.is_finite() && *s > 0.0)
                .unwrap_or(frame);
            end = end.max(pts + step);
        }
        if end.is_finite() {
            return Ok(end);
        }
        // Retry only a successful, empty seek. Never treat a timeout as EOF.
        ensure!(start > 0.0, "cannot determine video packet tail");
        start = (start - 120.0).max(0.0);
    }
}

fn metadata_span(duration: f64, origin: f64, flv: bool) -> f64 {
    if flv && origin > 0.0 && duration > origin {
        duration - origin
    } else {
        duration
    }
}

pub(super) fn inspect(req: &Request) -> Result<Source> {
    let meta = probe(req, &req.video)?;
    let (v, a) = streams(&meta)?;
    let dim = |field: &str| {
        v[field]
            .as_u64()
            .filter(|n| (1..=65535).contains(n))
            .map(|n| n as u32)
            .context("invalid video dimensions")
    };
    let width = dim("width")?;
    let height = dim("height")?;
    let rate = rate(&v["r_frame_rate"])
        .or_else(|| rate(&v["avg_frame_rate"]))
        .unwrap_or(30.0)
        .clamp(1.0, 240.0);
    // Integral CFR keeps every 90 s boundary on an exact frame even for NTSC inputs.
    let fps = rate.ceil().min(30.0) as u32;
    let origin = finite(&meta["format"]["start_time"])
        .or_else(|| {
            let video = finite(&v["start_time"])?;
            Some(
                a.and_then(|audio| finite(&audio["start_time"]))
                    .map_or(video, |t| t.min(video)),
            )
        })
        .context("cannot determine video timeline start")?;
    let flv = req
        .video
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("flv"));
    let fallback = finite(&meta["format"]["duration"])
        .filter(|d| *d > 0.0)
        .map(|d| metadata_span(d, origin, flv))
        .or_else(|| finite(&v["duration"]).filter(|d| *d > 0.0));
    let fast = if flv {
        flv_tail(&req.video).ok().flatten().filter(|t| *t >= origin)
    } else {
        None
    };
    let elapsed = match fast {
        Some(last) => last - origin + 1.0 / rate,
        None => match scan_end(req, origin + fallback.unwrap_or_default(), 1.0 / rate) {
            Ok(end) => end - origin,
            Err(error) => {
                check(&req.stop)?;
                let Some(span) = fallback else {
                    return Err(error);
                };
                tracing::warn!(
                    "Video tail unavailable ({error:#}); using media metadata: {span:.3}s"
                );
                span
            }
        },
    };
    check(&req.stop)?;
    ensure!(
        elapsed.is_finite() && elapsed > 0.0 && elapsed < 10_000_000.0,
        "invalid video duration {elapsed}"
    );
    // Never create a zero-frame trailing segment from rounding noise.
    let seconds = (elapsed * fps as f64).round().max(1.0) / fps as f64;
    tracing::info!(
        "Source {width}x{height}: origin={origin:.3} span={seconds:.3}s, output={fps}fps"
    );
    Ok(Source {
        width,
        height,
        audio: a.is_some(),
        fps,
        seconds,
        native_fps: (flv
            && v["codec_name"] == "h264"
            && a.is_some_and(|t| t["codec_name"] == "aac")
            && (29.9..=120.0).contains(&rate))
        .then_some(rate.round() as u32),
        yuv420p: v["pix_fmt"].as_str() == Some("yuv420p"),
        jpeg420: v["pix_fmt"].as_str() == Some("yuvj420p"),
    })
}

fn timing(meta: &Value, expected: f64, audio: bool, fps: u32) -> Result<f64> {
    let (video, sound) = streams(meta)?;
    ensure!(
        sound.is_some() == audio,
        "unexpected or missing audio stream"
    );
    for track in [Some(video), sound, Some(&meta["format"])]
        .into_iter()
        .flatten()
    {
        let kind = track["codec_type"].as_str().unwrap_or("container");
        let start =
            finite(&track["start_time"]).with_context(|| format!("missing {kind} start"))?;
        let duration =
            finite(&track["duration"]).with_context(|| format!("missing {kind} duration"))?;
        ensure!(start.abs() <= 0.15 && duration > 0.0 && (duration - expected).abs() <= 0.15,
            "invalid {kind} timeline: start {start:.3}s, duration {duration:.3}s, expected {expected:.3}s");
    }
    if let Some(frames) = finite(&video["nb_frames"]) {
        ensure!(
            (frames - expected * fps as f64).abs() < 0.5,
            "unexpected frame count {frames}, expected {:.0}",
            expected * fps as f64
        );
    }
    let actual = finite(&video["duration"]).context("missing video duration")?;
    ensure!(
        (actual - expected).abs() < 0.5 / fps as f64,
        "video lost frames ({actual:.6}s vs {expected:.6}s)"
    );
    Ok(actual)
}

pub(super) fn validate(req: &Request, path: &Path, source: Source, expected: f64) -> Result<f64> {
    ensure!(path.metadata()?.len() > 0, "empty file: {}", path.display());
    for attempt in 0..3 {
        check(&req.stop)?;
        match probe(req, path) {
            Ok(meta) => return timing(&meta, expected, source.audio, source.fps),
            Err(error) if attempt == 2 => return Err(error),
            Err(error) => {
                tracing::warn!("Temporary probe failure {}: {error:#}", path.display());
                for _ in 0..20 * (attempt + 1) {
                    check(&req.stop)?;
                    thread::sleep(Duration::from_millis(100));
                }
            }
        }
    }
    bail!("segment probe failed")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tag(buf: &mut Vec<u8>, ts: u32, packet: u8, cts: i32) {
        buf.extend([9, 0, 0, 6]);
        buf.extend(&ts.to_be_bytes()[1..]);
        buf.extend([(ts >> 24) as u8, 0, 0, 0, 0x17, packet]);
        buf.extend(&cts.to_be_bytes()[1..]);
        buf.extend([0xff, 0, 0, 0, 17]);
    }

    #[test]
    fn flv_signed_cts_reordered_frames_and_partial_tail() {
        let mut bytes = b"arbitrary window prefix".to_vec();
        tag(&mut bytes, 58_000, 0, 0);
        tag(&mut bytes, 58_100, 1, 80);
        tag(&mut bytes, 58_200, 1, -60);
        tag(&mut bytes, 88_000, 2, 0);
        tag(&mut bytes, 99_000, 1, 0);
        bytes.pop();
        assert_eq!(flv_pts(&bytes), Some(58.180));
        assert_eq!(flv_pts(&bytes[..30]), None);
    }

    #[test]
    fn nonzero_start_correction_is_flv_specific() {
        assert_eq!(metadata_span(170.0, 58.0, true), 112.0);
        assert_eq!(metadata_span(170.0, 58.0, false), 170.0);
        assert_eq!(metadata_span(170.0, -1.0, true), 170.0);
    }

    #[test]
    fn validate_all_tracks_and_detect_lost_frames() {
        let mut m = json!({"streams":[{"codec_type":"video","duration":"90","start_time":"0.1","nb_frames":"2700"}], "format":{"duration":"90.1","start_time":"0.1"}});
        assert!(timing(&m, 90.0, false, 30).is_ok());
        assert!(timing(&m, 90.0, true, 30).is_err());
        m["streams"][0]["nb_frames"] = json!(2699);
        assert!(timing(&m, 90.0, false, 30).is_err());
        m["streams"][0]["nb_frames"] = json!(2700);
        m["streams"]
            .as_array_mut()
            .unwrap()
            .push(json!({"codec_type":"audio", "start_time":"0.078", "duration":"90.02"}));
        assert!(timing(&m, 90.0, true, 30).is_ok());
        for bad in ["NaN", "inf", "108.05", "40"] {
            m["streams"][1]["duration"] = json!(bad);
            assert!(timing(&m, 90.0, true, 30).is_err());
        }
        m["streams"][1]["duration"] = json!(90);
        m["format"]["duration"] = json!(106.6);
        assert!(timing(&m, 90.0, true, 30).is_err());
    }
}
