//! Run tools directly (no shell). Drain both pipes while polling for cancellation.
use anyhow::{bail, ensure, Context, Result};
use std::{
    collections::VecDeque,
    io::{BufRead, BufReader, Read},
    process::{Child, Command, Stdio},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
    thread,
    time::{Duration, Instant},
};
use tokio_util::sync::CancellationToken;

pub(super) fn check(stop: &CancellationToken) -> Result<()> {
    ensure!(!stop.is_cancelled(), "cancelled");
    Ok(())
}

struct Running(Child);
impl Drop for Running {
    fn drop(&mut self) {
        // Covers I/O failures and unwinding through a progress callback too.
        if !matches!(self.0.try_wait(), Ok(Some(_))) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

#[derive(Default)]
struct Counters {
    frames: AtomicU64,
    micros: AtomicU64,
}
impl Counters {
    fn record(&self, line: &str) {
        let Some((name, value)) = line.split_once('=') else {
            return;
        };
        let counter = match name {
            "frame" => &self.frames,
            // Both keys have microsecond units, despite the historical spelling.
            "out_time_us" | "out_time_ms" => &self.micros,
            _ => return,
        };
        if let Ok(n) = value.trim().parse() {
            counter.fetch_max(n, Ordering::Relaxed);
        }
    }

    fn snapshot(&self) -> (u64, u64) {
        (
            self.frames.load(Ordering::Relaxed),
            self.micros.load(Ordering::Relaxed),
        )
    }
}

fn diagnostics(pipe: impl Read) -> String {
    let mut first = Vec::new();
    let mut last = VecDeque::new();
    let mut damage = Vec::new();
    for bytes in BufReader::new(pipe).split(b'\n').map_while(Result::ok) {
        let text = String::from_utf8_lossy(&bytes[..bytes.len().min(2048)])
            .trim()
            .to_owned();
        if text.is_empty() {
            continue;
        }
        let lower = text.to_ascii_lowercase();
        if [
            "packet mismatch",
            "concatenated flv",
            "corrupt decoded frame",
        ]
        .iter()
        .any(|s| lower.contains(s))
        {
            if damage.len() < 4 && !damage.contains(&text) {
                damage.push(text);
            }
        } else if first.len() < 8 {
            first.push(text);
        } else {
            if last.len() == 20 {
                last.pop_front();
            }
            last.push_back(text);
        }
    }
    if !damage.is_empty() {
        damage.push("Input may be damaged; repair the source before retrying".into());
    }
    damage.extend(first);
    damage.extend(last);
    damage.join("\n")
}

fn output(pipe: impl Read, progress: Option<Arc<Counters>>) -> std::io::Result<String> {
    let mut bytes = Vec::new();
    for line in BufReader::new(pipe).split(b'\n') {
        let line = line?;
        if let Some(counters) = &progress {
            counters.record(&String::from_utf8_lossy(&line));
        } else {
            // An unindexed tail probe can stream hours of packet PTS. Retain
            // complete lines from its tail, not an unbounded copy of the scan.
            if bytes.len() > 8 * 1024 * 1024 {
                bytes.clear();
            }
            bytes.extend_from_slice(&line);
            bytes.push(b'\n');
        }
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

#[cfg(windows)]
fn wait_step(child: &Child, limit: Duration) {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::System::Threading::WaitForSingleObject;
    let ms = limit.as_millis().min(u32::MAX as u128) as u32;
    // SAFETY: child owns a live Windows process handle; WaitForSingleObject wakes
    // immediately when the child exits instead of sleeping a full polling interval.
    unsafe {
        WaitForSingleObject(child.as_raw_handle(), ms);
    }
}

#[cfg(not(windows))]
fn wait_step(_child: &Child, limit: Duration) {
    thread::sleep(limit);
}

#[cfg(windows)]
pub(super) fn creation_flags(show_console: bool) -> u32 {
    if show_console {
        0x0000_0010 // CREATE_NEW_CONSOLE
    } else {
        0x0800_0000 // CREATE_NO_WINDOW
    }
}

pub(super) fn capture(
    cmd: &mut Command,
    stop: &CancellationToken,
    budget: Duration,
) -> Result<String> {
    run(cmd, stop, budget, false, None)
}

pub(super) fn encode(
    cmd: &mut Command,
    stop: &CancellationToken,
    show_console: bool,
    report: &dyn Fn(f64),
) -> Result<()> {
    run(
        cmd,
        stop,
        Duration::from_secs(180),
        show_console,
        Some(report),
    )
    .map(|_| ())
}

fn run(
    cmd: &mut Command,
    stop: &CancellationToken,
    budget: Duration,
    show_console: bool,
    progress: Option<&dyn Fn(f64)>,
) -> Result<String> {
    check(stop)?;
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(creation_flags(show_console));
    }
    #[cfg(not(windows))]
    let _ = show_console;
    let tool = cmd.get_program().to_string_lossy().into_owned();
    let mut child = Running(
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .with_context(|| format!("Cannot start {tool}"))?,
    );
    #[cfg(windows)]
    let job =
        super::windows::bind(&child.0).inspect_err(|e| tracing::warn!("FFmpeg job object: {e}"));
    let stdout = child.0.stdout.take().context("missing stdout")?;
    let stderr = child.0.stderr.take().context("missing stderr")?;
    let counters = Arc::new(Counters::default());
    let watch = progress.map(|_| counters.clone());
    let reader = thread::spawn(move || output(stdout, watch));
    let errors = thread::spawn(move || diagnostics(stderr));
    let mut previous = (0, 0);
    let mut advanced = Instant::now();
    let status = loop {
        if let Some(status) = child.0.try_wait()? {
            break Some(status);
        }
        let current = counters.snapshot();
        if current != previous {
            advanced = Instant::now();
            if let Some(report) = progress {
                report(current.1 as f64 / 1_000_000.0);
            }
            previous = current;
        }
        if stop.is_cancelled() || advanced.elapsed() >= budget {
            break None;
        }
        wait_step(&child.0, Duration::from_millis(50));
    };
    drop(child); // terminate and reap before waiting for EOF
    #[cfg(windows)]
    drop(job);
    let detail = errors
        .join()
        .map_err(|_| anyhow::anyhow!("stderr reader panicked"))?;
    let result = reader
        .join()
        .map_err(|_| anyhow::anyhow!("stdout reader panicked"))?;
    check(stop)?;
    let Some(status) = status else {
        if progress.is_some() {
            bail!(
                "ffmpeg timeout: no encoding progress for {}s\n{detail}",
                budget.as_secs_f64()
            );
        }
        bail!("{tool} timed out after {}s\n{detail}", budget.as_secs_f64());
    };
    ensure!(status.success(), "{tool} failed ({status}): {detail}");
    Ok(result?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_real_progress_resets_watchdog() {
        let counts = Counters::default();
        for line in [
            "progress=continue",
            "out_time_us=N/A",
            "frame=0",
            "out_time_ms=-50",
        ] {
            counts.record(line);
        }
        assert_eq!(counts.snapshot(), (0, 0));
        for line in [
            "out_time_ms=2500000",
            "out_time_us=2500000",
            "frame= 12",
            "frame=2",
            "out_time_ms=1",
        ] {
            counts.record(line);
        }
        assert_eq!(counts.snapshot(), (12, 2_500_000));
    }

    #[test]
    fn diagnostics_keep_early_and_structural_errors() {
        let trace = format!(
            "Option not found\n{}Packet mismatch\nConcatenated FLV\n{}end\n",
            "PTS invalid\n".repeat(100),
            "PTS invalid\n".repeat(100)
        );
        let message = diagnostics(trace.as_bytes());
        for detail in [
            "Option not found",
            "Packet mismatch",
            "Concatenated FLV",
            "repair the source",
            "end",
        ] {
            assert!(message.contains(detail));
        }
        assert!(message.lines().count() <= 36);
    }

    #[test]
    fn cancelled_command_never_starts() {
        let stop = CancellationToken::new();
        stop.cancel();
        let result = capture(
            &mut Command::new("not-a-program"),
            &stop,
            Duration::from_secs(1),
        );
        assert_eq!(result.unwrap_err().to_string(), "cancelled");
    }

    #[cfg(windows)]
    #[test]
    fn creation_flags_follow_show_ffmpeg_console_setting() {
        assert_eq!(creation_flags(false), 0x0800_0000);
        assert_eq!(creation_flags(true), 0x0000_0010);
    }
}
