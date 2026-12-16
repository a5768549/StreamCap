//! Experimental Windows x64 GPU path. Feed AVC to NVDEC, re-encode displayed
//! frames with NVENC, preserve original AAC and build the MP4 index in Rust.
#[path = "../../../src/bin/native/avc.rs"]
mod avc;
mod clock;
mod color;
#[path = "../../../src/tail/detector.rs"]
mod detector;
mod effects;
mod flow;
#[path = "../../../src/bin/native/flv.rs"]
mod flv;
mod glyph;
#[path = "../../../src/bin/native/mp4.rs"]
mod mp4;
mod output;
mod paint;
mod rich;
#[path = "../../../src/bin/native/stsd.rs"]
mod stsd;
mod xml;
use anyhow::{ensure, Context, Result};
use std::{
    ffi::c_void,
    fs::File,
    io::{BufReader, BufWriter, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    time::Instant,
};

type Emit = unsafe extern "C" fn(*mut c_void, *const u8, u32, i64) -> i32;
type Paint = unsafe extern "C" fn(*mut c_void, u32, *mut *const u8, *mut u32) -> i32;
extern "C" {
    fn sc_open(w: u32, h: u32, fps: u32, sink: Emit) -> *mut c_void;
    fn sc_plan(
        session: *mut c_void,
        times: *const i64,
        repeats: *const u8,
        n: u32,
        step: u32,
        parts: u32,
        paint: Option<Paint>,
        chat: *mut c_void,
        sync: i32,
        kbps: u32,
    ) -> i32;
    fn sc_push(session: *mut c_void, data: *const u8, len: u32, pts: i64, out: *mut c_void) -> i32;
    fn sc_close(session: *mut c_void);
}
struct Session(*mut c_void);
impl Drop for Session {
    fn drop(&mut self) {
        unsafe { sc_close(self.0) }
    }
}
struct Sink {
    w: BufWriter<File>,
    v: mp4::Track,
    a: mp4::Track,
    pos: u64,
    buf: Vec<u8>,
    // Output errors are carried by the owning Outputs instance.
}
impl Sink {
    fn video(&mut self, bytes: &[u8], ts: i64) -> Result<()> {
        self.buf.clear();
        let mut sps = None;
        let mut pps = None;
        let mut key = false;
        let mut vcl = false;
        let mut starts = bytes
            .windows(3)
            .enumerate()
            .filter_map(|(i, s)| (s == [0, 0, 1]).then_some(i))
            .peekable();
        while let Some(i) = starts.next() {
            let mut end = starts.peek().copied().unwrap_or(bytes.len());
            while end > i + 3 && bytes[end - 1] == 0 {
                end -= 1;
            }
            ensure!(end > i + 3, "empty Annex B unit");
            let nal = &bytes[i + 3..end];
            let ty = nal[0] & 31;
            match ty {
                7 => {
                    sps = Some(nal);
                    continue;
                }
                8 => {
                    pps = Some(nal);
                    continue;
                }
                5 => {
                    key = true;
                    vcl = true;
                }
                1 => vcl = true,
                _ => (),
            }
            self.buf
                .extend_from_slice(&u32::try_from(nal.len())?.to_be_bytes());
            self.buf.extend_from_slice(nal);
        }
        if sps.is_some() || pps.is_some() {
            let s = sps.context("missing SPS")?;
            let p = pps.context("missing PPS")?;
            ensure!(s.len() >= 4, "short SPS");
            let mut cfg = vec![1, s[1], s[2], s[3], 255, 225];
            cfg.extend_from_slice(&u16::try_from(s.len())?.to_be_bytes());
            cfg.extend_from_slice(s);
            cfg.push(1);
            cfg.extend_from_slice(&u16::try_from(p.len())?.to_be_bytes());
            cfg.extend_from_slice(p);
            self.v.configure(&cfg)?;
        }
        ensure!(vcl, "no slice");
        self.v
            .add(ts.try_into()?, Some((0, key)), self.buf.len(), self.pos)?;
        self.w.write_all(&self.buf)?;
        self.pos += self.buf.len() as u64;
        Ok(())
    }
}
// Synchronous bitstream callback and multi-file lifetime are in output.rs.
fn annex_config(cfg: &[u8]) -> Result<Vec<u8>> {
    ensure!(
        cfg.len() >= 7 && cfg[4] & 3 == 3,
        "requires 4-byte AVC lengths"
    );
    let mut pos = 6;
    let mut v = Vec::new();
    for part in 0..2 {
        let count = if part == 0 {
            cfg[5] & 31
        } else {
            let n = *cfg.get(pos).context("no PPS count")?;
            pos += 1;
            n
        };
        for _ in 0..count {
            let n = u16::from_be_bytes(cfg.get(pos..pos + 2).context("config length")?.try_into()?)
                as usize;
            pos += 2;
            v.extend_from_slice(&[0, 0, 0, 1]);
            v.extend_from_slice(cfg.get(pos..pos + n).context("invalid parameter set")?);
            pos += n;
        }
    }
    Ok(v)
}
#[derive(Default)]
struct Options {
    xml: Option<PathBuf>,
    rich: Option<PathBuf>,
    font: Option<PathBuf>,
    split: u32,
    sync: bool,
    kbps: Option<u32>,
    frames: Option<u32>,
}
fn transcode(src: &Path, dst: &Path, fps: u32, opts: Options) -> Result<()> {
    let start = Instant::now();
    ensure!(!dst.try_exists()?, "output exists");
    let mut file = File::open(src)?;
    let before = file.metadata()?;
    ensure!(before.is_file(), "not a regular file");
    // Do not rewrite original recordings. Ignore only byte-exact duplicated
    // suffixes already proven by the recorder's FLV metadata detector.
    let window = before.len().min(detector::MAX_WINDOW as u64);
    file.seek(SeekFrom::End(-(window as i64)))?;
    let mut tail = vec![0; window as usize];
    file.read_exact(&mut tail)?;
    file.rewind()?;
    let duplicate = detector::duplicate_suffix(&tail).unwrap_or(0);
    drop(tail);
    let limit = before.len() - duplicate as u64;
    if duplicate > 0 {
        eprintln!("ignoring confirmed duplicate tail: {duplicate} bytes");
    }
    let mut plan = clock::Plan::read(&mut file, fps, opts.split, limit)?;
    if let Some(want) = opts.frames {
        ensure!(
            opts.split == 0 && want >= 2 && want.abs_diff(plan.frames) <= 1,
            "incompatible requested frame count"
        );
        if want < plan.frames {
            *plan
                .repeats
                .iter_mut()
                .rev()
                .find(|n| **n > 0)
                .context("empty cadence")? -= 1;
        }
        if want > plan.frames {
            *plan.repeats.last_mut().context("no frames")? += 1;
        }
        plan.frames = want;
    }
    let mut rows = opts.xml.as_deref().map(xml::load).transpose()?;
    ensure!(
        opts.rich.is_none() || opts.xml.is_none(),
        "ambiguous caption input"
    );
    let mut scene = opts.rich.as_deref().map(rich::read).transpose()?;
    let font = if scene.is_some() || rows.as_ref().is_some_and(|r| !r.is_empty()) {
        let path = opts.font.unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("WINDIR").unwrap_or_else(|| r"C:\Windows".into()))
                .join(r"Fonts\NotoSansSC-VF.ttf")
        });
        ensure!(
            path.metadata()
                .context("missing Noto Sans SC: provide --font")?
                .len()
                <= 64 * 1024 * 1024,
            "font too large"
        );
        std::fs::read(path)?
    } else {
        vec![]
    };
    let mut fallback = Vec::new();
    if !font.is_empty() {
        let dir = PathBuf::from(std::env::var_os("WINDIR").unwrap_or_else(|| r"C:\Windows".into()))
            .join("Fonts");
        for name in ["seguiemj.ttf", "arialbd.ttf", "seguisym.ttf"] {
            let file = dir.join(name);
            if file.metadata().is_ok_and(|m| m.len() <= 32 * 1024 * 1024) {
                if let Ok(data) = std::fs::read(file) {
                    fallback.push(data);
                }
            }
        }
    }
    let mut output = output::Outputs::new(dst, plan)?;
    let mut chat: Option<Box<paint::Chat<'_>>> = None;
    let mut driver: Option<Session> = None;
    let mut codec = None;
    let mut avcc = Vec::new();
    let mut annex = Vec::new();
    let mut count = 0usize;
    let check =
        |session: &Session, data: &[u8], time: i64, out: &mut output::Outputs| -> Result<()> {
            ensure!(
                unsafe {
                    sc_push(
                        session.0,
                        data.as_ptr(),
                        data.len().try_into()?,
                        time,
                        (out as *mut output::Outputs).cast(),
                    )
                } != 0,
                "decoder/encoder failed at {time}"
            );
            Ok(())
        };
    let res = flv::demux(
        BufReader::with_capacity(1024 * 1024, (&file).take(limit)),
        |event| {
            match event {
                flv::Tag::Avcc(data) => {
                    ensure!(avcc.is_empty() || avcc == data, "changed config");
                    if !avcc.is_empty() {
                        return Ok(());
                    }
                    let cfg = avc::parse_avcc(data)?;
                    let (width, height) = cfg.dims;
                    avcc.extend_from_slice(data);
                    annex = annex_config(data)?;
                    codec = Some(cfg);
                    output.dims = (width, height);
                    let mut painter = None;
                    let mut ctx = std::ptr::null_mut();
                    if let Some(layout) = scene.as_ref() {
                        ensure!(
                            layout.dims == (width, height),
                            "scene dimensions do not match input"
                        );
                    }
                    if scene.is_some() || rows.as_ref().is_some_and(|r| !r.is_empty()) {
                        let messages = rows.take().unwrap_or_default();
                        let mut captions = Box::new(paint::Chat::new(
                            &font,
                            &fallback,
                            messages,
                            (width, height),
                        )?);
                        if let Some(mut layout) = scene.take() {
                            captions.layout_rich(&mut layout)?;
                            captions.scene = Some(layout);
                        }
                        ctx = (&mut *captions as *mut paint::Chat<'_>).cast();
                        painter = Some(paint::paint as Paint);
                        chat = Some(captions);
                    }
                    // The plan vectors and optional Chat allocation outlive Session. Only
                    // sc_push invokes callbacks, synchronously on this thread.
                    let p = &output.plan;
                    let handle = unsafe { sc_open(width.into(), height.into(), 30, output::emit) };
                    ensure!(!handle.is_null(), "GPU initialization failed");
                    driver = Some(Session(handle));
                    ensure!(
                        unsafe {
                            sc_plan(
                                handle,
                                p.display.as_ptr(),
                                p.repeats.as_ptr(),
                                p.display.len().try_into()?,
                                p.step,
                                p.segments,
                                painter,
                                ctx,
                                opts.sync as i32,
                                opts.kbps.unwrap_or(6000),
                            )
                        } != 0,
                        "GPU plan rejected"
                    );
                }
                flv::Tag::Asc(data) => {
                    stsd::aac_config(data)?;
                    output.configure(data)?;
                }
                flv::Tag::Audio { dts, data } => {
                    output.audio(dts, data)?;
                }
                flv::Tag::Video {
                    dts,
                    cts,
                    key,
                    data,
                } => {
                    let cfg = codec.as_ref().context("missing codec")?;
                    let idr = avc::validate_au(cfg, data)?;
                    ensure!(key == idr && (count > 0 || key), "unexpected keyframe");
                    let mut p = 0;
                    while p < data.len() {
                        let size = u32::from_be_bytes(data[p..p + 4].try_into()?) as usize;
                        p += 4;
                        annex.extend_from_slice(&[0, 0, 0, 1]);
                        annex.extend_from_slice(&data[p..p + size]);
                        p += size;
                    }
                    if count.is_multiple_of(300) {
                        println!("out_time_us={}", u64::from(output.frames) * 1_000_000 / 30);
                    }
                    count += 1;
                    check(
                        driver.as_ref().context("no driver")?,
                        &annex,
                        i64::from(dts) + i64::from(cts),
                        &mut output,
                    )?;
                    annex.clear();
                }
            }
            Ok(())
        },
    );
    if let Some(e) = output.err.take() {
        return Err(e);
    }
    if let Some(e) = chat.as_mut().and_then(|c| c.error.take()) {
        return Err(e);
    }
    res?;
    let finish = check(driver.as_ref().context("no stream")?, &[], 0, &mut output);
    drop(driver);
    if let Some(e) = output.err.take() {
        return Err(e);
    }
    if let Some(e) = chat.as_mut().and_then(|c| c.error.take()) {
        return Err(e);
    }
    finish?;
    ensure!(
        before.len() == file.metadata()?.len()
            && before.modified()? == file.metadata()?.modified()?,
        "source changed"
    );
    ensure!(
        count == output.plan.display.len(),
        "input sample count changed"
    );
    let frames = output.frames;
    let parts = output.plan.segments;
    let updates = chat.as_ref().map_or(0, |c| c.updates);
    if let Some(c) = chat.as_ref() {
        eprintln!("unavailable_glyphs={}", c.missing.len());
    }
    output.publish()?;
    println!("input_frames={count} frames={frames} fps=30 segments={parts} chat_updates={updates} elapsed_ms={}",start.elapsed().as_millis());
    Ok(())
}
fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    let usage="StreamCap-NV30 INPUT.flv NEW.mp4 INPUT_FPS [--xml CHAT.xml | --rich SCR1] [--font FONT.ttf] [--split SECONDS] [--sync] [--kbps 500..50000] [--frames EXPECTED]";
    let src = PathBuf::from(args.next().context(usage)?);
    let dst = PathBuf::from(args.next().context(usage)?);
    let fps = args
        .next()
        .context(usage)?
        .to_str()
        .context("fps")?
        .parse::<u32>()?;
    let mut opts = Options::default();
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--xml") => opts.xml = Some(args.next().context(usage)?.into()),
            Some("--rich") => opts.rich = Some(args.next().context(usage)?.into()),
            Some("--font") => opts.font = Some(args.next().context(usage)?.into()),
            Some("--split") => {
                opts.split = args
                    .next()
                    .context(usage)?
                    .to_str()
                    .context("split")?
                    .parse()?;
                ensure!(opts.split > 0, "invalid segment duration");
            }
            Some("--kbps") => {
                let n = args
                    .next()
                    .context(usage)?
                    .to_str()
                    .context("kbps")?
                    .parse::<u32>()?;
                ensure!((500..=50000).contains(&n), "invalid kbps");
                opts.kbps = Some(n);
            }
            Some("--frames") => {
                opts.frames = Some(
                    args.next()
                        .context(usage)?
                        .to_str()
                        .context("frames")?
                        .parse()?,
                )
            }
            Some("--sync") => opts.sync = true,
            _ => anyhow::bail!(usage),
        }
    }
    transcode(&src, &dst, fps, opts)
}
