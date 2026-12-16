//! Split by the shared presentation clock. Never stop the decoder, parser,
//! encoder or caption clock at a boundary. Only the MP4 index and writer turn over.
use super::{avc, clock::Plan, mp4, Sink};
use anyhow::{ensure, Context, Result};
use std::{
    collections::BTreeMap,
    ffi::c_void,
    fs::File,
    io::{BufWriter, Write},
    path::{Path, PathBuf},
};
use tempfile::{NamedTempFile, TempDir};

enum Stage {
    File(NamedTempFile),
    Parts(TempDir),
}
pub struct Outputs {
    pub plan: Plan,
    target: PathBuf,
    open: BTreeMap<u32, Sink>,
    stage: Stage,
    asc: Vec<u8>,
    pub dims: (u16, u16),
    pub frames: u32,
    audio: usize,
    video_part: u32,
    audio_part: u32,
    closed: u32,
    pub err: Option<anyhow::Error>,
}
impl Outputs {
    pub fn new(dst: &Path, plan: Plan) -> Result<Self> {
        ensure!(!dst.try_exists()?, "output exists");
        let parent = dst
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let stage = if plan.step == 0 {
            ensure!(
                dst.extension()
                    .is_some_and(|s| s.eq_ignore_ascii_case("mp4")),
                "provide a new .mp4 path"
            );
            Stage::File(NamedTempFile::new_in(parent)?)
        } else {
            ensure!(
                !dst.extension()
                    .is_some_and(|s| s.eq_ignore_ascii_case("mp4")),
                "provide a new directory for --split"
            );
            Stage::Parts(
                tempfile::Builder::new()
                    .prefix(".sc-parts-")
                    .tempdir_in(parent)?,
            )
        };
        Ok(Self {
            plan,
            target: dst.into(),
            open: BTreeMap::new(),
            stage,
            asc: vec![],
            dims: (0, 0),
            frames: 0,
            audio: 0,
            video_part: 0,
            audio_part: 0,
            closed: 0,
            err: None,
        })
    }
    pub fn configure(&mut self, asc: &[u8]) -> Result<()> {
        ensure!(self.asc.is_empty() || self.asc == asc, "changed AAC header");
        if self.asc.is_empty() {
            self.asc.extend_from_slice(asc);
        }
        Ok(())
    }
    fn sink(&mut self, part: u32) -> Result<&mut Sink> {
        ensure!(
            part >= self.closed && part < self.plan.segments && part <= self.closed + 2,
            "excessively skewed A/V interleave"
        );
        if let std::collections::btree_map::Entry::Vacant(entry) = self.open.entry(part) {
            let file = match &self.stage {
                Stage::File(f) => f.reopen()?,
                Stage::Parts(dir) => {
                    File::create_new(dir.path().join(format!("part-{:04}.mp4", part + 1)))?
                }
            };
            let mut w = BufWriter::with_capacity(1024 * 1024, file);
            let pos = mp4::start(&mut w)?;
            let mut v = mp4::Track::default();
            v.fixed_30 = true;
            entry.insert(Sink {
                w,
                v,
                a: Default::default(),
                pos,
                buf: vec![],
            });
        }
        Ok(self.open.get_mut(&part).unwrap())
    }
    pub fn audio(&mut self, dts: u32, data: &[u8]) -> Result<()> {
        let part = self.plan.audio_part(dts)?;
        ensure!(
            part >= self.audio_part && !self.asc.is_empty(),
            "unordered audio or missing config"
        );
        self.audio_part = part;
        let local = u32::try_from(
            i64::from(dts)
                - self.plan.origin
                - i64::from(part) * i64::from(self.plan.step) * 1000 / 30,
        )?;
        if self.sink(part)?.a.config.is_empty() {
            let asc = self.asc.clone();
            self.sink(part)?.a.configure(&asc)?;
        }
        let s = self.sink(part)?;
        s.a.add(local, None, data.len(), s.pos)?;
        s.w.write_all(data)?;
        s.pos += data.len() as u64;
        self.audio += 1;
        self.retire(self.audio_part.min(self.video_part))
    }
    fn video(&mut self, frame: u32, data: &[u8]) -> Result<()> {
        ensure!(
            frame == self.frames && frame < self.plan.frames,
            "unexpected frame index {frame}"
        );
        let part = self.plan.part(frame);
        let local = frame - part * self.plan.step;
        self.video_part = part;
        let sink = self.sink(part)?;
        sink.video(data, (i64::from(local) * 1000 + 15) / 30)?;
        // Track::add requires IDR as first video sample of each new output.
        self.frames += 1;
        self.retire(self.audio_part.min(self.video_part))
    }
    fn retire(&mut self, limit: u32) -> Result<()> {
        while self.closed < limit {
            let mut s = self.open.remove(&self.closed).context("missing segment")?;
            ensure!(
                avc::parse_avcc(&s.v.config)?.dims == self.dims,
                "unexpected output dimensions"
            );
            let want = if self.closed + 1 == self.plan.segments {
                self.plan.frames - self.closed * self.plan.step
            } else {
                self.plan.step
            };
            ensure!(s.v.len() == want as usize, "segment frame count mismatch");
            let duration = mp4::finish(&mut s.w, &s.v, &s.a, self.dims, s.pos)?;
            eprintln!(
                "part={} frames={} audio={} duration_ms={duration}",
                self.closed + 1,
                want,
                s.a.len()
            );
            self.closed += 1;
        }
        Ok(())
    }
    pub fn publish(mut self) -> Result<()> {
        ensure!(
            self.frames == self.plan.frames && self.audio == self.plan.audio_packets,
            "incomplete output"
        );
        self.retire(self.plan.segments)?;
        ensure!(!self.target.try_exists()?, "output already exists");
        match self.stage {
            Stage::File(f) => {
                f.persist_noclobber(&self.target)?;
            }
            Stage::Parts(dir) => {
                // Windows directory renames reject an existing destination. Staging and final paths share the same parent.
                std::fs::rename(dir.path(), &self.target)?;
                let _ = dir.keep();
            }
        }
        Ok(())
    }
}
// Called only from the parser thread, never from a driver completion thread.
pub unsafe extern "C" fn emit(ctx: *mut c_void, ptr: *const u8, len: u32, index: i64) -> i32 {
    if ctx.is_null()
        || ptr.is_null()
        || len == 0
        || len > 32 * 1024 * 1024
        || !(0..=u32::MAX as i64).contains(&index)
    {
        return 0;
    }
    std::panic::catch_unwind(|| {
        let out = unsafe { &mut *ctx.cast::<Outputs>() };
        let data = unsafe { std::slice::from_raw_parts(ptr, len as usize) };
        match out.video(index as u32, data) {
            Ok(()) => 1,
            Err(e) => {
                out.err = Some(e);
                0
            }
        }
    })
    .unwrap_or(0)
}
