//! Optional integration test using only the local FFmpeg distribution and a synthetic recording.
use super::*;
use std::{process::Command, time::Duration};

fn sample(req: &Request, path: &Path, at: &str) -> Result<f64> {
    let mut decode = Command::new(&req.ffmpeg);
    decode
        .args([
            "-hide_banner",
            "-nostdin",
            "-v",
            "error",
            "-threads",
            "2",
            "-filter_threads",
            "1",
            "-ss",
            at,
            "-i",
        ])
        .arg(path)
        .args([
            "-an",
            "-vf",
            "signalstats,metadata=mode=print:key=lavfi.signalstats.YAVG:file=-",
            "-frames:v",
            "1",
            "-f",
            "null",
            "-",
        ]);
    let text = process::capture(&mut decode, &req.stop, Duration::from_secs(10))?;
    let luma = text
        .lines()
        .find_map(|s| s.strip_prefix("lavfi.signalstats.YAVG="))
        .context("could not decode boundary frame")?
        .parse::<f64>()?;
    ensure!(luma > 40., "black frame at {at} in {}", path.display());
    Ok(luma)
}

#[test]
#[ignore = "requires third_party/ffmpeg; no network or real recordings"]
fn ffmpeg_fixture() -> Result<()> {
    let root = tempfile::tempdir()?;
    let make_request = || {
        let mut req = request(root.path());
        let tools = Path::new(env!("CARGO_MANIFEST_DIR")).join("third_party/ffmpeg");
        let suffix = std::env::consts::EXE_SUFFIX;
        req.ffmpeg = tools.join(format!("ffmpeg{suffix}"));
        req.ffprobe = tools.join(format!("ffprobe{suffix}"));
        req.mode = "chat_image".into();
        req
    };
    let req = make_request();
    let mut synth = Command::new(&req.ffmpeg);
    synth
        .args([
            "-hide_banner",
            "-nostdin",
            "-v",
            "error",
            "-n",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=320x240:rate=10:duration=92",
            "-f",
            "lavfi",
            "-i",
            "sine=sample_rate=48000:duration=92",
            "-vf",
            "select='lt(t,40)+gte(t,41)'",
            "-fps_mode",
            "vfr",
            "-af",
            "aselect='lt(t,40)+gte(t,41)'",
            "-c:a",
            "aac",
            "-threads",
            "2",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-g",
            "20",
            "-output_ts_offset",
            "58",
        ])
        .arg(&req.video);
    process::capture(&mut synth, &req.stop, Duration::from_secs(30))?;
    fs::write(
        req.video.with_extension("xml"),
        "<i><d p=\"89.2,1\" user=\"測試\">[微笑]跨片[微笑]</d></i>",
    )?;
    let original = fs::read(&req.video)?;
    let source = timeline::inspect(&req)?;
    let mut start = Command::new(&req.ffprobe);
    start
        .args([
            "-v",
            "error",
            "-show_entries",
            "format=start_time",
            "-of",
            "csv=p=0",
            "-i",
        ])
        .arg(&req.video);
    let origin: f64 = process::capture(&mut start, &req.stop, Duration::from_secs(10))?
        .trim()
        .parse()?;
    assert!((origin - 58.0).abs() < 0.1, "{origin}");
    assert!(source.audio);
    assert!((source.seconds - 92.0).abs() < 0.1, "{source:?}");
    let stem = req.video.file_stem().unwrap().to_str().unwrap();
    let parts = plan(&req, stem, source.seconds);
    let key = signature(&req, stem, source)?;
    let stop = req.stop.clone();
    let err = render(req, |stage, _| {
        if stage == "concat" {
            stop.cancel();
        }
    })
    .unwrap_err();
    assert_eq!(err.root_cause().to_string(), "cancelled", "{err:#}");
    let req = make_request();
    assert!(parts.iter().all(|p| p.reusable(&req, source, &key)));
    let before = sample(&req, &parts[0].file, "89.85")?;
    let after = sample(&req, &parts[1].file, "0.05")?;
    sample(&req, &parts[0].file, "40.5")?;
    assert!(!req.output.join("[測試] it's_danmu.mp4").exists());
    fs::write(&parts[1].file, b"damaged")?;
    assert!(!parts[1].reusable(&req, source, &key));
    let last = Mutex::new(0.0);
    let out = render(req, |_, pct| {
        let mut previous = last.lock();
        assert!((*previous..=100.0).contains(&pct));
        *previous = pct;
    })?;
    assert_eq!(last.into_inner(), 100.0);
    let req = make_request();
    assert_eq!(fs::read(&req.video)?, original);
    timeline::validate(&req, &out, source, source.seconds)?;
    assert!((before - sample(&req, &out, "89.85")?).abs() < 6.0);
    assert!((after - sample(&req, &out, "90.05")?).abs() < 6.0);
    sample(&req, &out, "40.5")?;
    eprintln!(
        "FLV start={origin:.3}s, verified {:.3}s audio/video; seam YAVG={before:.2}/{after:.2}",
        source.seconds
    );
    assert!(parts
        .iter()
        .all(|p| !p.file.exists() && !p.checkpoint.exists()));
    Ok(())
}

// A broken mask may whiten the entire bottom of full-range recordings even
// though all time/length checks succeed. Test actual libass + overlay on both ranges.
#[test]
#[ignore = "requires third_party/ffmpeg; no network or real recordings"]
fn cached_chat_luma_and_event_boundaries() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let mut req = request(root);
    req.ffmpeg = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("third_party/ffmpeg")
        .join(format!("ffmpeg{}", std::env::consts::EXE_SUFFIX));
    let xml = req.video.with_extension("xml");
    fs::write(
        &xml,
        r#"<i><d p="0.23,1" user="Test">ABC</d><d p="0.61,1" user="Test">Multi</d></i>"#,
    )?;
    let ass = root.join("captions.ass");
    crate::captions::generate_with_options(&xml, &ass, 640, 360, "chat_plain", 0., 1., false)?;
    let cache =
        super::plain_cache::cached_graph(&fs::read_to_string(&ass)?, 640, 360, 30, 30).unwrap();
    for pix in ["yuv420p", "yuvj420p"] {
        let sample = |graph: &str, filename: &str| -> Result<Vec<u8>> {
            let file = root.join(filename);
            let mut cmd = Command::new(&req.ffmpeg);
            cmd.current_dir(root)
                .args([
                    "-nostdin",
                    "-loglevel",
                    "error",
                    "-filter_complex_threads",
                    "2",
                    "-f",
                    "lavfi",
                    "-i",
                    &format!("color=c=0x202020:s=640x360:r=30:d=1,format={pix}"),
                    "-filter_complex",
                    graph,
                    "-map",
                    "[vout]",
                    "-frames:v",
                    "30",
                    "-pix_fmt",
                    "yuv420p",
                    "-c:v",
                    "rawvideo",
                    "-threads",
                    "1",
                    "-f",
                    "rawvideo",
                ])
                .arg(&file);
            process::capture(&mut cmd, &req.stop, Duration::from_secs(20))?;
            Ok(fs::read(file)?)
        };
        let reference = sample(
            "[0:v:0]fps=30:start_time=0:eof_action=pass,ass=captions.ass[vout]",
            &format!("{pix}-ref"),
        )?;
        let actual = sample(&cache, &format!("{pix}-cached"))?;
        let luma = 640 * 360;
        let frame = luma * 3 / 2;
        assert_eq!(reference.len(), 30 * frame);
        assert_eq!(actual.len(), reference.len());
        for (i, (a, b)) in reference
            .chunks_exact(frame)
            .zip(actual.chunks_exact(frame))
            .enumerate()
        {
            assert_eq!(&a[luma - 640 * 24..luma], &b[luma - 640 * 24..luma]);
            let mae = a[..luma]
                .iter()
                .zip(&b[..luma])
                .map(|(x, y)| x.abs_diff(*y) as u64)
                .sum::<u64>() as f64
                / luma as f64;
            assert!(mae < 0.5, "{pix} frame {i}: {mae}");
            if i < 7 {
                assert_eq!(&a[..luma], &b[..luma]);
            }
        }
    }
    Ok(())
}
