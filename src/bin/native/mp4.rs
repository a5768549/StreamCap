//! Minimal ISO BMFF writer for finished AVC/AAC recordings. Preserve packet order in mdat.
use super::stsd;
use anyhow::{ensure, Context, Result};
use std::io::{Seek, SeekFrom, Write};

const MAX_SAMPLES: usize = 4_000_000;
#[derive(Default)]
pub struct Track {
    pub config: Vec<u8>,
    times: Vec<u32>,
    sizes: Vec<u32>,
    positions: Vec<u64>,
    composition: Vec<i32>,
    sync: Vec<u32>,
    // Explicitly opt in only for the CFR renderer. Copy mode keeps FLV DTS.
    pub fixed_30: bool,
}
impl Track {
    pub fn len(&self) -> usize {
        self.times.len()
    }
    pub fn configure(&mut self, config: &[u8]) -> Result<()> {
        ensure!(
            !config.is_empty() && config.len() <= 65535,
            "invalid codec header"
        );
        ensure!(
            self.config.is_empty() || self.config == config,
            "midstream codec change"
        );
        if self.config.is_empty() {
            self.config.extend_from_slice(config);
        }
        Ok(())
    }
    pub fn add(
        &mut self,
        dts: u32,
        video: Option<(i32, bool)>,
        size: usize,
        offset: u64,
    ) -> Result<()> {
        ensure!(
            self.times.len() < MAX_SAMPLES,
            "track too long for prototype"
        );
        ensure!(
            size > 0 && !self.config.is_empty(),
            "empty sample or missing setup"
        );
        ensure!(
            self.times.last().is_none_or(|prev| *prev < dts),
            "non-increasing DTS at packet {}: {} ms",
            self.len() + 1,
            dts
        );
        if let Some((cts, key)) = video {
            ensure!(
                key || !self.times.is_empty(),
                "video must start with a keyframe"
            );
            self.composition.push(cts);
            if key {
                self.sync.push(self.len() as u32 + 1);
            }
        }
        self.times.push(dts);
        self.sizes.push(size.try_into()?);
        self.positions.push(offset);
        Ok(())
    }
}

pub fn start(w: &mut (impl Write + Seek)) -> Result<u64> {
    w.write_all(b"\0\0\0\x20ftypisom\0\0\x02\0isomiso2avc1mp41")?;
    w.write_all(b"\0\0\0\x01mdat\0\0\0\0\0\0\0\0")?;
    Ok(48)
}

#[derive(Default)]
struct Boxes(Vec<u8>);
impl Boxes {
    fn u32(&mut self, v: u32) {
        self.0.extend(v.to_be_bytes());
    }
    fn u16(&mut self, v: u16) {
        self.0.extend(v.to_be_bytes());
    }
    fn u64(&mut self, v: u64) {
        self.0.extend(v.to_be_bytes());
    }
    fn bytes(&mut self, b: &[u8]) {
        self.0.extend_from_slice(b);
    }
    fn zeros(&mut self, n: usize) {
        self.0.resize(self.0.len() + n, 0);
    }
    fn atom(&mut self, t: &[u8; 4]) -> usize {
        let at = self.0.len();
        self.u32(0);
        self.bytes(t);
        at
    }
    fn full(&mut self, t: &[u8; 4], vf: u32) -> usize {
        let at = self.atom(t);
        self.u32(vf);
        at
    }
    fn patch(&mut self, at: usize, val: u32) {
        self.0[at..at + 4].copy_from_slice(&val.to_be_bytes());
    }
    fn end(&mut self, at: usize) {
        self.patch(at, (self.0.len() - at) as u32);
    }
    fn matrix(&mut self) {
        for x in [65536, 0, 0, 0, 65536, 0, 0, 0, 0x40000000] {
            self.u32(x);
        }
    }
    fn runs(&mut self, t: &[u8; 4], values: impl Iterator<Item = u32>) {
        let a = self.full(t, 0);
        self.u32(0);
        let mut prev = None;
        let mut n = 0;
        let mut run = 0;
        for v in values {
            if prev != Some(v) {
                self.u32(1);
                self.u32(v);
                prev = Some(v);
                run = 1;
                n += 1;
            } else {
                run += 1;
                self.patch(self.0.len() - 8, run);
            }
        }
        self.patch(a + 12, n);
        self.end(a);
    }
}

struct Timing {
    first: i64,
    last: i64, // presentation bounds in the source millisecond clock
    bias: i64, // turn signed CTS into version-0 ctts; remove via edit list
    scale: u32,
    tail: u32,
    duration: u64,
}
fn ticks(ms: i64, scale: u32) -> u64 {
    ((ms as u64) * u64::from(scale) + 500) / 1000
}
impl Track {
    fn timing(&self, scale: u32) -> Result<Timing> {
        ensure!(self.len() >= 2, "missing or too short track");
        let first_dts = i64::from(self.times[0]);
        if self.fixed_30 {
            ensure!(
                self.composition.len() == self.len()
                    && self.composition.iter().all(|&ct| ct == 0)
                    && first_dts == 0,
                "invalid 30 Hz track"
            );
            let duration = self.len() as u64;
            return Ok(Timing {
                first: 0,
                last: ((duration * 1000 + 15) / 30) as i64,
                bias: 0,
                scale: 30,
                tail: 1,
                duration,
            });
        }
        let mut first = first_dts;
        let mut last = i64::from(*self.times.last().unwrap());
        let mut bias = 0;
        let tail = if !self.composition.is_empty() {
            ensure!(
                self.composition.len() == self.len(),
                "incomplete composition table"
            );
            first = i64::MAX;
            last = i64::MIN;
            for (&dt, &ct) in self.times.iter().zip(&self.composition) {
                let pt = i64::from(dt) + i64::from(ct);
                first = first.min(pt);
                last = last.max(pt);
                bias = bias.max(-i64::from(ct));
            }
            // The FLV contains no explicit final duration. Use a local median,
            // not the final DTS delta which may include an upstream gap.
            let mut steps: Vec<_> = self.times[self.len().saturating_sub(61)..]
                .windows(2)
                .map(|a| a[1] - a[0])
                .collect();
            steps.sort_unstable();
            steps[steps.len() / 2]
        } else {
            1024
        };
        let duration =
            ticks(i64::from(*self.times.last().unwrap()) - first_dts, scale) + u64::from(tail);
        ensure!(
            duration <= u32::MAX as u64,
            "track exceeds 32-bit duration bound"
        );
        last += ((u64::from(tail) * 1000 + u64::from(scale) / 2) / u64::from(scale)) as i64;
        ensure!(
            last > first && last - first <= i64::from(u32::MAX),
            "invalid track duration"
        );
        Ok(Timing {
            first,
            last,
            bias,
            scale,
            tail,
            duration,
        })
    }
    fn write(
        &self,
        b: &mut Boxes,
        t: &Timing,
        origin: i64,
        dimensions: Option<(u16, u16)>,
    ) -> Result<()> {
        let video = dimensions.is_some();
        let (width, height) = dimensions.unwrap_or_default();
        let id = if video { 1 } else { 2 };
        let track = b.atom(b"trak");
        let tk = b.full(b"tkhd", 3);
        b.zeros(8);
        b.u32(id);
        b.zeros(4);
        b.u32((t.last - origin).try_into()?);
        b.zeros(12);
        b.u16(if video { 0 } else { 256 });
        b.zeros(2);
        b.matrix();
        b.u32(u32::from(width) << 16);
        b.u32(u32::from(height) << 16);
        b.end(tk);
        let delay = t.first - origin;
        let trim = t.first - i64::from(self.times[0]) + t.bias;
        ensure!(
            trim >= 0 && trim <= i64::from(i32::MAX),
            "invalid edit start"
        );
        if delay != 0 || trim != 0 {
            let ed = b.atom(b"edts");
            let el = b.full(b"elst", 0);
            b.u32(1 + u32::from(delay != 0));
            if delay > 0 {
                b.u32(delay.try_into()?);
                b.u32(u32::MAX);
                b.u32(65536);
            }
            b.u32((t.last - t.first).try_into()?);
            b.u32(ticks(trim, t.scale).try_into()?);
            b.u32(65536);
            b.end(el);
            b.end(ed);
        }
        let md = b.atom(b"mdia");
        let hd = b.full(b"mdhd", 0);
        b.zeros(8);
        b.u32(t.scale);
        b.u32(t.duration.try_into()?);
        b.u16(0x55c4);
        b.u16(0);
        b.end(hd);
        let handler = b.full(b"hdlr", 0);
        b.zeros(4);
        b.bytes(if video { b"vide" } else { b"soun" });
        b.zeros(12);
        b.bytes(b"StreamCap\0");
        b.end(handler);
        let minf = b.atom(b"minf");
        if video {
            let h = b.full(b"vmhd", 1);
            b.zeros(8);
            b.end(h);
        } else {
            let h = b.full(b"smhd", 0);
            b.zeros(4);
            b.end(h);
        }
        let di = b.atom(b"dinf");
        let dr = b.full(b"dref", 0);
        b.u32(1);
        let url = b.full(b"url ", 1);
        b.end(url);
        b.end(dr);
        b.end(di);
        let st = b.atom(b"stbl");
        if video {
            b.bytes(&stsd::video(&self.config, width, height)?);
        } else {
            let bytes = self.sizes.iter().map(|&x| u64::from(x)).sum::<u64>();
            let bitrate = (bytes * 8000 / (t.last - t.first) as u64).min(u32::MAX as u64);
            b.bytes(&stsd::audio(&self.config, bitrate as u32)?);
        }
        let base = i64::from(self.times[0]);
        let tick = |v: u32| ticks(i64::from(v) - base, t.scale);
        if self.fixed_30 {
            b.runs(b"stts", std::iter::repeat_n(1, self.len()));
        } else {
            b.runs(
                b"stts",
                self.times
                    .windows(2)
                    .map(|w| (tick(w[1]) - tick(w[0])) as u32)
                    .chain(std::iter::once(t.tail)),
            );
        }
        if video {
            if self.composition.iter().any(|&c| c != 0) {
                b.runs(
                    b"ctts",
                    self.composition
                        .iter()
                        .map(|&c| (i64::from(c) + t.bias) as u32),
                );
            }
            let ss = b.full(b"stss", 0);
            b.u32(self.sync.len() as u32);
            for &v in &self.sync {
                b.u32(v);
            }
            b.end(ss);
        }
        let sc = b.full(b"stsc", 0);
        for _ in 0..4 {
            b.u32(1);
        }
        b.end(sc);
        let sz = b.full(b"stsz", 0);
        b.u32(0);
        b.u32(self.len() as u32);
        for &v in &self.sizes {
            b.u32(v);
        }
        b.end(sz);
        let co = b.full(b"co64", 0);
        b.u32(self.len() as u32);
        for &v in &self.positions {
            b.u64(v);
        }
        b.end(co);
        b.end(st);
        b.end(minf);
        b.end(md);
        b.end(track);
        Ok(())
    }
}
pub fn finish(
    w: &mut (impl Write + Seek),
    v: &Track,
    a: &Track,
    dim: (u16, u16),
    end: u64,
) -> Result<u32> {
    let (rate, _) = stsd::aac_config(&a.config)?;
    let vt = v.timing(1000)?;
    let at = a.timing(rate)?;
    let origin = vt.first.min(at.first);
    let duration = (vt.last.max(at.last) - origin)
        .try_into()
        .context("duration overflow")?;
    ensure!(w.stream_position()? == end, "incorrect media offset");
    w.seek(SeekFrom::Start(40))?;
    w.write_all(&(end - 32).to_be_bytes())?;
    w.seek(SeekFrom::Start(end))?;
    let mut b = Boxes::default();
    let moov = b.atom(b"moov");
    let mv = b.full(b"mvhd", 0);
    b.zeros(8);
    b.u32(1000);
    b.u32(duration);
    b.u32(65536);
    b.u16(256);
    b.zeros(10);
    b.matrix();
    b.zeros(24);
    b.u32(3);
    b.end(mv);
    v.write(&mut b, &vt, origin, Some(dim))?;
    a.write(&mut b, &at, origin, None)?;
    b.end(moov);
    w.write_all(&b.0)?;
    w.flush()?;
    Ok(duration)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn timeline_and_b_frames() -> Result<()> {
        let mut track = Track::default();
        track.configure(&[1])?;
        for (i, ct) in [33, 82, 0, -16].into_iter().enumerate() {
            track.add(90_000 + i as u32 * 17, Some((ct, i == 0)), 4, 1u64 << 33)?;
        }
        let t = track.timing(1000)?;
        assert_eq!((t.first, t.last, t.bias), (90_033, 90_116, 16));
        assert!(track.add(90_000, None, 8, 0).is_err());
        assert!(track.configure(&[2]).is_err());
        Ok(())
    }
    #[test]
    fn exact_audio_clock() {
        assert_eq!(ticks(1000, 44100), 44100);
        assert_eq!(ticks(9558336, 48000), 458800128);
    }
}
