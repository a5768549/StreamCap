//! Preflight rejects discontinuities and plans the display-order cadence before
//! any expensive GPU work. No reads through FFprobe. PTS in ms, not tag DTS.
use crate::flv::{self, Tag};
use anyhow::{ensure, Context, Result};
use std::{
    fs::File,
    io::{BufReader, Read, Seek},
};
#[derive(Debug)]
pub struct Plan {
    pub display: Vec<i64>,
    pub repeats: Vec<u8>,
    pub origin: i64,
    pub frames: u32,
    pub audio_packets: usize,
    pub step: u32,
    pub segments: u32,
}
impl Plan {
    pub fn read(file: &mut File, source_fps: u32, seconds: u32, limit: u64) -> Result<Self> {
        let mut display = Vec::new();
        let mut audio = None;
        let mut end = None;
        let mut audio_packets = 0;
        let mut last = None;
        flv::demux(
            BufReader::with_capacity(1024 * 1024, (&*file).take(limit)),
            |tag| {
                match tag {
                    Tag::Video { dts, cts, .. } => {
                        ensure!(
                            display.len() < 4_000_000 && last.is_none_or(|t| t < dts),
                            "video DTS reset or packet limit"
                        );
                        last = Some(dts);
                        display.push(i64::from(dts) + i64::from(cts));
                    }
                    Tag::Audio { dts, .. } => {
                        let t = i64::from(dts);
                        ensure!(
                            audio_packets < 4_000_000 && end.is_none_or(|v| t > v && t - v < 500),
                            "audio discontinuity or packet limit"
                        );
                        end = Some(t);
                        audio.get_or_insert(t);
                        audio_packets += 1;
                    }
                    _ => {}
                }
                Ok(())
            },
        )?;
        file.rewind()?;
        Self::new(
            display,
            (
                audio.context("no AAC")?,
                end.context("no AAC")?,
                audio_packets,
            ),
            source_fps,
            seconds,
        )
    }
    fn new(
        mut display: Vec<i64>,
        audio: (i64, i64, usize),
        source_fps: u32,
        seconds: u32,
    ) -> Result<Self> {
        ensure!(
            (1..=120).contains(&source_fps) && display.len() >= 2 && audio.2 >= 2,
            "invalid input fps or missing packets"
        );
        display.sort_unstable();
        let first = display[0];
        let origin = first.min(audio.0);
        let last = *display.last().unwrap();
        ensure!(
            origin >= 0
                && last <= u32::MAX as i64
                && (first - audio.0).abs() < 500
                && (last - audio.1).abs() < 500,
            "unsupported A/V offset"
        );
        ensure!(
            display
                .windows(2)
                .all(|t| (1..500).contains(&(t[1] - t[0]))),
            "repeated PTS or gap >=500 ms"
        );
        let rate = (display.len() - 1) as f64 * 1000.0 / (last - first) as f64;
        ensure!(
            (rate / source_fps as f64 - 1.0).abs() < 0.10,
            "wrong nominal fps: observed {rate:.3}"
        );
        // vf_fps start_time=0, round=near, eof_action=pass. Keep the last
        // source picture that belongs to a tick. Fill initial ticks with first.
        let end_ms = last - origin + (1000 + i64::from(source_fps) / 2) / i64::from(source_fps);
        let frames = u32::try_from((end_ms * 30 + 999) / 1000)?;
        ensure!(
            (2..=4_000_000).contains(&frames),
            "unsupported output length"
        );
        let mut repeats = Vec::with_capacity(display.len());
        let mut tick = 0;
        for next in display.iter().skip(1) {
            let until = (((next - origin) * 30 + 500) / 1000) as u32;
            repeats.push(u8::try_from(until - tick)?);
            tick = until;
        }
        repeats.push(u8::try_from(frames - tick)?);
        let step = if seconds == 0 {
            0
        } else {
            ensure!(
                (2..=3600).contains(&seconds),
                "segment seconds must be 2..3600"
            );
            seconds * 30
        };
        // Do not publish an unplayable last clip with zero or one audio packet.
        let segments = 1 + frames.saturating_sub(30).checked_div(step).unwrap_or(0);
        ensure!(segments <= 10000, "too many segments");
        Ok(Self {
            display,
            repeats,
            origin,
            frames,
            audio_packets: audio.2,
            step,
            segments,
        })
    }
    pub fn part(&self, frame: u32) -> u32 {
        frame
            .checked_div(self.step)
            .unwrap_or(0)
            .min(self.segments - 1)
    }
    pub fn audio_part(&self, t: u32) -> Result<u32> {
        let dt = i64::from(t) - self.origin;
        ensure!(dt >= 0, "negative audio offset");
        Ok(self.part(u32::try_from(dt * 30 / 1000)?))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn b_frames_nonzero_origin_and_tail() {
        for (n, delay, want) in [(2640, 23, 1321), (5760, 27, 2881), (5400, 27, 2701)] {
            let mut times: Vec<i64> = (0..n)
                .map(|i| 72_000 + delay + (i * 1000 + 30) / 60)
                .collect();
            let last = *times.last().unwrap();
            times.swap(2, 3);
            let plan = Plan::new(times, (72_000, last - 20, 2000), 60, 90).unwrap();
            assert_eq!(plan.frames, want);
            assert_eq!(plan.repeats.iter().map(|&x| x as u32).sum::<u32>(), want);
            assert_eq!(plan.segments, if n == 5760 { 2 } else { 1 });
            assert!(plan.repeats.contains(&0));
            if plan.segments == 2 {
                assert_eq!(plan.audio_part(161999).unwrap(), 0);
                assert_eq!(plan.audio_part(162000).unwrap(), 1);
            }
        }
    }
    #[test]
    fn malformed_gap() {
        assert!(Plan::new(vec![0, 0], (0, 20, 2), 60, 0).is_err());
        assert!(Plan::new(vec![0, 999], (0, 999, 2), 60, 0).is_err());
    }
    #[test]
    fn upsample() {
        let p = Plan::new(
            (0..2400).map(|i| 58_000 + i * 40).collect(),
            (58_000, 154_000, 4501),
            25,
            90,
        )
        .unwrap();
        assert_eq!(p.frames, 2880);
        assert_eq!(p.repeats.iter().filter(|&&r| r == 2).count(), 480);
    }
}
