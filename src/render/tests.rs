use super::*;

#[path = "fixture.rs"]
mod integration;

fn request(root: &Path) -> Request {
    Request {
        video: root.join("[測試] it's.flv"),
        processing: root.join("processing"),
        output: root.join("output"),
        ffmpeg: "ffmpeg".into(),
        ffprobe: "ffprobe".into(),
        mode: "chat_plain".into(),
        engine: "auto".into(),
        force: false,
        show_ffmpeg_console: false,
        allow_asset_download: false,
        stop: CancellationToken::new(),
    }
}
#[test]
fn native_gate_requires_chat_and_compatible_input() {
    let mut req = request(Path::new("."));
    let mut s = Source {
        width: 1080,
        height: 1920,
        audio: true,
        fps: 30,
        seconds: 90.0,
        native_fps: Some(60),
        jpeg420: true,
        yuv420p: false,
    };
    assert!(engines::eligible(&req, s));
    for mode in ["chat", "chat_image"] {
        req.mode = mode.into();
        assert!(engines::eligible(&req, s));
    }
    req.mode = "marquee".into();
    assert!(!engines::eligible(&req, s));
    req.mode = "chat_plain".into();
    s.native_fps = None;
    assert!(!engines::eligible(&req, s));
    s.native_fps = Some(30);
    s.audio = false;
    assert!(!engines::eligible(&req, s));
    s.audio = true;
    s.width = 1079;
    assert!(!engines::eligible(&req, s));
}

#[test]
fn split_exact_boundary_and_retain_short_tail() {
    let req = request(Path::new("."));
    let parts = plan(&req, "a", 180.0);
    assert_eq!(parts.len(), 2);
    assert_eq!(parts[1].seconds, 90.0);
    let parts = plan(&req, "a", 180.033);
    assert_eq!(parts.len(), 2);
    assert_eq!(parts.iter().map(|p| p.seconds).sum::<f64>(), 180.033);
    assert_eq!(plan(&req, "a", 0.033)[0].seconds, 0.033);
    let parts = plan(&req, "a", 180.5);
    assert_eq!(parts.len(), 3);
    assert_eq!(parts[2].seconds, 0.5);
    assert_eq!(parts[2].start, 180.0);
    assert!(parts[2].file.ends_with("a_danmu_03.mp4"));
}

#[test]
fn concat_uses_local_escaped_filenames() {
    let line = concat_entry(Path::new("folder/[測試] it's.mp4"), 1.5).unwrap();
    assert_eq!(line, "file './[測試] it'\\''s.mp4'\nduration 1.500000\n");
    assert!(concat_entry(Path::new("a\nfile evil.mp4"), 12.).is_err());
}

#[test]
fn cancelled_request_does_not_touch_disk() {
    let dir = tempfile::tempdir().unwrap();
    let req = request(dir.path());
    req.stop.cancel();
    assert_eq!(
        render(req, |_, _| panic!()).unwrap_err().to_string(),
        "cancelled"
    );
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[test]
fn staging_does_not_damage_old_segment_or_original() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut req = request(dir.path());
    fs::create_dir_all(&req.processing)?;
    fs::create_dir_all(&req.output)?;
    fs::write(&req.video, b"original")?;
    let xml = req.video.with_extension("xml");
    fs::write(&xml, b"<i/>")?;
    let source = Source {
        width: 160,
        height: 90,
        seconds: 90.,
        fps: 30,
        native_fps: None,
        audio: false,
        yuv420p: true,
        jpeg420: false,
    };
    let key = signature(&req, "stream", source)?;
    let parts = plan(&req, "stream", 90.);
    let segment = &parts[0];
    fs::write(&segment.file, b"old segment")?;
    {
        let failed = staging(&req)?;
        fs::write(&failed, b"partial data")?;
    }
    assert_eq!(fs::read(&segment.file)?, b"old segment");
    assert_eq!(fs::read_dir(&req.output)?.count(), 1);
    let staged = staging(&req)?;
    fs::write(&staged, b"new segment")?;
    segment.save(staged, &key)?;
    assert_eq!(
        fs::read_to_string(&segment.checkpoint)?,
        segment.marker(&key)?
    );
    assert_eq!(fs::read(&req.video)?, b"original");
    req.mode = "chat".into();
    assert_ne!(key, signature(&req, "stream", source)?);
    req.mode = "chat_plain".into();
    fs::write(xml, b"<i><d/></i>")?;
    assert_ne!(key, signature(&req, "stream", source)?);
    Ok(())
}

#[test]
fn no_force_preserves_existing_output() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let req = request(dir.path());
    fs::create_dir_all(&req.output)?;
    let out = req.output.join("[測試] it's_danmu.mp4");
    fs::write(&out, b"good output")?;
    assert_eq!(render(req, |_, _| {}).unwrap_err().to_string(), "exists");
    assert_eq!(fs::read(out)?, b"good output");
    Ok(())
}

#[test]
fn cached_segment_duration_reused_only_while_stamp_matches() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let seg_path = dir.path().join("part_01.mp4");
    fs::write(&seg_path, b"verified-segment-bytes")?;
    let expected = stamp(&seg_path)?;
    assert_eq!(stamp(&seg_path)?, expected);
    fs::write(&seg_path, b"tampered-segment-bytes-longer")?;
    assert_ne!(stamp(&seg_path)?, expected);
    Ok(())
}
