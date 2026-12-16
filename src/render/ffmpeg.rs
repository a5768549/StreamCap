use super::{
    process::{capture, check, encode},
    timeline::Source,
    Request, Segment,
};
use crate::captions::Overlay;
use anyhow::{ensure, Context, Result};
use parking_lot::Mutex;
use std::{
    collections::{BTreeMap, HashMap},
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        LazyLock,
    },
    time::{Duration, SystemTime},
};

const CPU: &str = "libx264";
const HW_ORDER: [&str; 3] = ["h264_nvenc", "h264_qsv", "h264_amf"];

type CacheKey = (PathBuf, u64, SystemTime);
static DETECTED_CODEC: LazyLock<Mutex<HashMap<CacheKey, &'static str>>> =
    LazyLock::new(Default::default);

pub(super) struct Encoder {
    cache_key: Option<CacheKey>,
    candidates: Vec<&'static str>,
    index: AtomicUsize,
    legacy_script: AtomicBool,
}

fn hardware_failure(encoder: &str, message: &str) -> bool {
    let family: &[&str] = match encoder {
        "h264_nvenc" => &["nvenc", "cuda", "nvcuda", "libnvidia-encode"],
        "h264_qsv" => &["qsv", "mfx", "vpl"],
        "h264_amf" => &["amf"],
        _ => return false,
    };
    let error = message.to_ascii_lowercase();
    if [
        "option not found",
        "unrecognized option",
        "error splitting the argument list",
        "no such filter",
        "error initializing filter",
        "error parsing filter",
        "failed to find any fallback with glyph",
        "ffmpeg timeout",
    ]
    .iter()
    .any(|s| error.contains(s))
    {
        return false;
    }
    error.contains(&format!("unknown encoder '{encoder}'"))
        || error.lines().any(|line| {
            family.iter().any(|s| line.contains(s))
                && [
                    "failed",
                    "cannot load",
                    "cannot init",
                    "no capable devices",
                    "unsupported",
                    "no nvenc capable devices",
                    "not supported",
                    "not available",
                    "does not support",
                    "not found",
                    "required",
                    "out of memory",
                    "error initializing",
                    "error creating",
                    "error opening",
                    "error loading",
                    "minimum required",
                ]
                .iter()
                .any(|s| line.contains(s))
        })
}

fn threads() -> String {
    let cores = std::thread::available_parallelism().map_or(2, |n| n.get());
    (cores / 2).clamp(2, 8).to_string()
}

fn cache_key(ffmpeg: &Path) -> Option<CacheKey> {
    let meta = fs::metadata(ffmpeg).ok()?;
    Some((ffmpeg.to_owned(), meta.len(), meta.modified().ok()?))
}

#[cfg(windows)]
fn has_system_dll(name: &str) -> bool {
    let root = std::env::var_os("SystemRoot")
        .or_else(|| std::env::var_os("WINDIR"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    root.join("System32").join(name).is_file()
}

fn base(req: &Request) -> Command {
    let mut cmd = Command::new(&req.ffmpeg);
    cmd.current_dir(&req.processing).args([
        "-hide_banner",
        "-nostdin",
        "-nostats",
        "-loglevel",
        "warning",
        "-y",
        "-progress",
        "pipe:1",
        "-filter_threads",
        &threads(),
        "-filter_complex_threads",
        &threads(),
    ]);
    cmd
}

fn video_options(cmd: &mut Command, codec: &str, source_yuv420p: bool) {
    if !source_yuv420p {
        cmd.args(["-pix_fmt", "yuv420p"]);
    }
    if codec == CPU {
        cmd.args(["-threads", &threads()]);
    }
    cmd.args(["-c:v", codec]);
    match codec {
        "h264_nvenc" => {
            cmd.args(["-preset", "p4", "-bf", "0"]);
        }
        CPU => {
            cmd.args([
                "-preset", "veryfast", "-bf", "0", "-b:v", "2000k", "-maxrate", "4000k",
                "-bufsize", "4000k",
            ]);
        }
        "h264_qsv" | "h264_amf" => {
            cmd.args(["-bf", "0", "-b:v", "2000k", "-maxrate", "4000k"]);
        }
        _ => {}
    }
}

fn input(cmd: &mut Command, path: &Path, start: f64) {
    cmd.args(["-fflags", "+genpts", "-threads", &threads()]);
    // On Douyin FLVs -ss 0 with apad may stall forever before frame 1.
    if start > 0.0005 {
        cmd.arg("-ss").arg(format!("{start:.3}"));
    }
    cmd.arg("-i").arg(path);
}

pub(super) fn output(
    cmd: &mut Command,
    codec: &str,
    source_yuv420p: bool,
    seconds: f64,
    audio: bool,
    path: &Path,
) {
    video_options(cmd, codec, source_yuv420p);
    if audio {
        cmd.args([
            "-map",
            "0:a:0",
            "-af",
            "aresample=async=1:first_pts=0,apad",
            "-c:a",
            "aac",
            "-b:a",
            "128k",
        ]);
    } else {
        cmd.arg("-an");
    }
    cmd.arg("-t").arg(format!("{seconds:.6}")).arg(path);
}

// All paths in the filter expression are internal ASCII names. The source,
// output and working directory never enter FFmpeg's filter parser.
fn graph(base: &str, overlays: &[Overlay], cwd: &Path) -> Result<String> {
    let mut uses = BTreeMap::new();
    for (idx, item) in overlays.iter().enumerate() {
        let name = item
            .path
            .file_name()
            .and_then(|s| s.to_str())
            .context("invalid PNG path")?;
        let hash = name.strip_suffix(".png").context("expected PNG overlay")?;
        ensure!(
            item.path == cwd.join("assets").join(name)
                && hash.len() == 64
                && hash.bytes().all(|b| b.is_ascii_hexdigit()),
            "unexpected PNG overlay path"
        );
        ensure!(
            item.width > 0
                && item.height > 0
                && item.start.is_finite()
                && item.end.is_finite()
                && item.end > item.start,
            "invalid overlay range"
        );
        uses.entry((name, item.width, item.height))
            .or_insert_with(Vec::new)
            .push(idx);
    }
    let mut graph = format!("[0:v:0]{base}[v0]");
    for ((name, w, h), items) in uses {
        // Decode each unique PNG once. Overlay's default repeatlast holds that
        // frame without image loops or additional input handles per occurrence.
        graph.push_str(&format!(";movie=assets/{name}:dec_threads=1,scale={w}:{h}"));
        if items.len() > 1 {
            graph.push_str(&format!(",split={}", items.len()));
        }
        for i in items {
            graph.push_str(&format!("[i{i}]"));
        }
    }
    for (i, item) in overlays.iter().enumerate() {
        graph.push_str(&format!(
            ";[v{i}][i{i}]overlay={}:{}:enable='gte(t,{:.6})*lt(t,{:.6})'[v{}]",
            item.x,
            item.y,
            item.start,
            item.end,
            i + 1
        ));
    }
    Ok(graph)
}

impl Encoder {
    pub(super) fn selected(candidates: Vec<&'static str>) -> Self {
        debug_assert!(!candidates.is_empty());
        Self {
            cache_key: None,
            candidates,
            index: AtomicUsize::new(0),
            legacy_script: AtomicBool::new(false),
        }
    }
    pub(super) fn label(&self) -> &'static str {
        self.current().1
    }
    pub fn detect(req: &Request) -> Result<Self> {
        let key = cache_key(&req.ffmpeg);
        if let Some(cached) = key
            .as_ref()
            .and_then(|k| DETECTED_CODEC.lock().get(k).copied())
        {
            let mut candidates = vec![cached];
            if cached != CPU {
                candidates.push(CPU);
            }
            tracing::info!("Selected video encoder (cached): {cached}");
            return Ok(Self {
                cache_key: key,
                candidates,
                index: AtomicUsize::new(0),
                legacy_script: AtomicBool::new(false),
            });
        }
        #[cfg(windows)]
        {
            // Avoid spawning throwaway -encoders + CUDA-init probe processes on
            // every CLI invocation when an NVIDIA driver is present; burn() still
            // falls back deterministically on any real hardware_failure().
            if has_system_dll("nvcuda.dll") {
                let mut candidates = vec!["h264_nvenc"];
                if has_system_dll("libvpl.dll") || has_system_dll("libmfxhw64.dll") {
                    candidates.push("h264_qsv");
                }
                if has_system_dll("amfrt64.dll") {
                    candidates.push("h264_amf");
                }
                candidates.push(CPU);
                tracing::info!("Selected video encoder: {}", candidates[0]);
                return Ok(Self {
                    cache_key: key,
                    candidates,
                    index: AtomicUsize::new(0),
                    legacy_script: AtomicBool::new(false),
                });
            }
        }
        let table = capture(
            Command::new(&req.ffmpeg).args(["-hide_banner", "-encoders"]),
            &req.stop,
            Duration::from_secs(15),
        )?;
        let mut preferred = CPU;
        for codec in HW_ORDER {
            if !table
                .lines()
                .any(|l| l.split_whitespace().nth(1) == Some(codec))
            {
                continue;
            }
            let mut cmd = Command::new(&req.ffmpeg);
            cmd.args([
                "-hide_banner",
                "-nostdin",
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=size=320x240:rate=1",
                "-frames:v",
                "1",
            ]);
            video_options(&mut cmd, codec, false);
            cmd.args(["-f", "null", "-"]);
            match capture(&mut cmd, &req.stop, Duration::from_secs(12)) {
                Ok(_) => {
                    preferred = codec;
                    break;
                }
                Err(e) => {
                    check(&req.stop)?;
                    tracing::info!("{codec} unavailable: {e:#}");
                }
            }
        }
        if let Some(ref k) = key {
            DETECTED_CODEC.lock().insert(k.clone(), preferred);
        }
        let mut candidates = vec![preferred];
        if preferred != CPU {
            candidates.push(CPU);
        }
        tracing::info!("Selected video encoder: {preferred}");
        Ok(Self {
            cache_key: key,
            candidates,
            index: AtomicUsize::new(0),
            legacy_script: AtomicBool::new(false),
        })
    }

    fn current(&self) -> (usize, &'static str) {
        let idx = self
            .index
            .load(Ordering::Acquire)
            .min(self.candidates.len() - 1);
        (idx, self.candidates[idx])
    }

    #[allow(clippy::too_many_arguments)]
    pub fn burn(
        &self,
        req: &Request,
        source: Source,
        part: &Segment,
        work: &Path,
        path: &Path,
        first_attempt: bool,
        report: &dyn Fn(f64),
    ) -> Result<&'static str> {
        let ass = work.join("captions.ass");
        let overlays = crate::captions::generate_with_options(
            &req.video.with_extension("xml"),
            &ass,
            source.width,
            source.height,
            &req.mode,
            part.start,
            part.start + part.seconds,
            // The full ASS pass already populated the cache. Do not retry failed
            // downloads for every new slice or produce inconsistent layouts.
            false,
        )?;
        check(&req.stop)?;
        let mut filter = format!(
            "fps={}:start_time=0:eof_action=pass,ass=captions.ass",
            source.fps
        );
        if !source.width.is_multiple_of(2) || !source.height.is_multiple_of(2) {
            filter.push_str(",pad=ceil(iw/2)*2:ceil(ih/2)*2");
        }
        let script = !overlays.is_empty();
        if script {
            fs::write(
                work.join("overlay.ffscript"),
                graph(&filter, &overlays, work)?,
            )?;
        }
        let overlay_label = format!("[v{}]", overlays.len());
        let mut cached = false;
        if !script && first_attempt && super::plain_cache::enabled(req, source) {
            if let Some(graph) = super::plain_cache::prepare(&ass, source, part.seconds) {
                match fs::write(work.join("overlay.ffscript"), graph) {
                    Ok(()) => {
                        cached = true;
                        tracing::info!(segment = part.index + 1, "Static chat layer enabled");
                    }
                    Err(e) => {
                        tracing::warn!("Cannot stage static chat layer; using original ASS: {e}")
                    }
                }
            }
        }
        loop {
            let (idx, codec) = self.current();
            tracing::info!("FFmpeg segment {} using {codec}", part.index + 1);
            let legacy = self.legacy_script.load(Ordering::Relaxed);
            let mut cmd = base(req);
            cmd.current_dir(work);
            input(&mut cmd, &req.video, part.start);
            if script || cached {
                let option = if legacy {
                    "-filter_complex_script"
                } else {
                    "-/filter_complex"
                };
                cmd.args([
                    option,
                    "overlay.ffscript",
                    "-map",
                    if cached { "[vout]" } else { &overlay_label },
                ]);
            } else {
                cmd.args(["-vf", &filter, "-map", "0:v:0"]);
            }
            output(
                &mut cmd,
                codec,
                source.yuv420p,
                part.seconds,
                source.audio,
                path,
            );
            match encode(&mut cmd, &req.stop, req.show_ffmpeg_console, report) {
                Ok(()) => {
                    if let Some(ref k) = self.cache_key {
                        DETECTED_CODEC.lock().insert(k.clone(), codec);
                    }
                    return Ok(codec);
                }
                Err(err) => {
                    check(&req.stop)?;
                    let detail = err.to_string().to_ascii_lowercase();
                    if (script || cached)
                        && !legacy
                        && detail.contains("/filter_complex")
                        && (detail.contains("unrecognized option")
                            || detail.contains("option not found"))
                    {
                        self.legacy_script.store(true, Ordering::Relaxed);
                    } else if idx + 1 < self.candidates.len() && hardware_failure(codec, &detail) {
                        let next = self.candidates[idx + 1];
                        tracing::warn!("{codec} failed; retrying with {next}: {err:#}");
                        let _ = self.index.compare_exchange(
                            idx,
                            idx + 1,
                            Ordering::AcqRel,
                            Ordering::Relaxed,
                        );
                    } else if cached {
                        tracing::warn!("Static chat layer failed; retrying original ASS: {err:#}");
                        cached = false;
                    } else {
                        return Err(err);
                    }
                }
            }
        }
    }
}

pub(super) fn concat(
    req: &Request,
    list: &Path,
    output: &Path,
    copy: bool,
    report: &dyn Fn(f64),
) -> Result<()> {
    let mut cmd = base(req);
    cmd.current_dir(&req.output)
        .args(["-f", "concat", "-safe", "0", "-i"])
        .arg(list)
        .args(["-map", "0:v:0", "-map", "0:a:0?"]);
    if copy {
        cmd.args(["-c", "copy"]);
    } else {
        video_options(&mut cmd, CPU, false);
        cmd.args(["-c:a", "copy"]);
    }
    cmd.arg(output);
    encode(&mut cmd, &req.stop, req.show_ffmpeg_console, report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fallback_only_for_actual_hardware_errors() {
        for message in [
            "[h264_nvenc] Cannot load nvcuda.dll\nInvalid argument",
            "OpenEncodeSessionEx failed [nvenc]",
            "Unknown encoder 'h264_nvenc'",
            "[h264_nvenc] OpenEncodeSessionEx failed: out of memory (10)",
            "[h264_nvenc] No NVENC capable devices found",
            "[h264_nvenc] Driver does not support the required nvenc API version",
        ] {
            assert!(hardware_failure("h264_nvenc", message));
            assert!(!hardware_failure(CPU, message));
            assert!(!hardware_failure(
                "h264_nvenc",
                &format!("{message}\nNo such filter: ass")
            ));
        }
        for message in [
            "configuration: --enable-nvenc\nError opening input file",
            "invalid argument",
            "[h264_nvenc] error\nOption not found",
            "ffmpeg timeout",
        ] {
            assert!(!hardware_failure("h264_nvenc", message));
        }
    }

    #[test]
    fn no_zero_seek_and_cut_after_inputs() {
        for start in [0., 90.] {
            let mut cmd = Command::new("ffmpeg");
            input(&mut cmd, Path::new("source.flv"), start);
            output(
                &mut cmd,
                "h264_nvenc",
                false,
                90.0,
                true,
                Path::new("out.mp4"),
            );
            let args: Vec<_> = cmd.get_args().map(|a| a.to_str().unwrap()).collect();
            assert_eq!(args.contains(&"-ss"), start > 0.0);
            let index = |s| args.iter().position(|arg| *arg == s).unwrap();
            if start > 0.0 {
                assert!(index("-ss") < index("-i"));
            }
            assert!(index("-t") > index("-i"));
            assert!(args.contains(&"aresample=async=1:first_pts=0,apad"));
            assert!(args.contains(&"-pix_fmt"));
            assert_eq!(args[index("-bf") + 1], "0");
        }
        let mut yuv = Command::new("ffmpeg");
        output(
            &mut yuv,
            "h264_nvenc",
            true,
            90.0,
            true,
            Path::new("out.mp4"),
        );
        let args: Vec<_> = yuv.get_args().map(|a| a.to_str().unwrap()).collect();
        assert!(!args.contains(&"-pix_fmt"));
    }

    #[test]
    fn duplicated_image_decoded_once_and_paths_confined() {
        let cwd = Path::new("room [a]'s");
        let png = cwd.join("assets").join(format!("{}.png", "a".repeat(64)));
        let image = |start| Overlay {
            path: png.clone(),
            x: 12,
            y: 15,
            width: 24,
            height: 24,
            start,
            end: start + 1.,
        };
        let images = [image(0.), image(1.)];
        let result = graph("null", &images, cwd).unwrap();
        assert_eq!(result.matches("movie=").count(), 1);
        assert!(result.contains("split=2[i0][i1]"));
        assert!(result.contains("lt(t,2.000000)"));
        assert!(graph("null", &images, Path::new("other")).is_err());
    }
}
