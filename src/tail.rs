//! Only the recorder's own, newly-created handle is eligible for in-place finalization.
//! Historical recordings are read-only inputs; a repair is always a new file.
mod detector;

use anyhow::{ensure, Result};
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

const HEADER: &[u8] = b"FLV\x01\x05\0\0\0\x09\0\0\0\0";

fn inspect(file: &mut File, size: u64) -> io::Result<u64> {
    if size < HEADER.len() as u64 {
        return Ok(0);
    }
    file.rewind()?;
    let mut header = [0; HEADER.len()];
    file.read_exact(&mut header)?;
    if header != HEADER {
        return Ok(0);
    }
    let window = (size - HEADER.len() as u64).min(detector::MAX_WINDOW as u64) as usize;
    // A normal recording only needs a small scratch buffer. Avoid allocating
    // a multi-MiB window per room unless we actually see the AMF marker.
    let mut block = vec![0; window.min(64 * 1024)];
    let mut end = size;
    let floor = size - window as u64;
    while end > floor {
        let start = floor.max(end.saturating_sub(block.len() as u64));
        let slice = &mut block[..(end - start) as usize];
        file.seek(SeekFrom::Start(start))?;
        file.read_exact(slice)?;
        if slice.windows(10).any(|w| w == b"onMetaData") {
            let mut tail = vec![0; window];
            file.seek(SeekFrom::Start(floor))?;
            file.read_exact(&mut tail)?;
            return Ok(detector::duplicate_suffix(&tail).unwrap_or(0) as u64);
        }
        if start == floor {
            break;
        }
        end = start + 9;
    }
    Ok(0)
}

/// Called after flush, before publishing the completed recording. Never reopen by path.
pub(crate) fn finalize(mut file: File) -> io::Result<u64> {
    let size = file.metadata()?.len();
    let remove = inspect(&mut file, size)?;
    if remove > 0 {
        if file.metadata()?.len() != size {
            return Err(io::Error::other("recording changed during tail check"));
        }
        file.set_len(size - remove)?;
    }
    Ok(remove)
}

/// With no output this is a read-only inspection. Never create a copy on no match.
pub(crate) fn repair(input: &Path, output: Option<&Path>) -> Result<u64> {
    let mut file = File::open(input)?;
    let original = file.metadata()?;
    ensure!(original.is_file(), "not a regular file");
    let size = original.len();
    let remove = inspect(&mut file, size)?;
    if let Some(path) = output {
        ensure!(!path.try_exists()?, "output already exists");
        ensure!(remove > 0, "no exact duplicate tail; no file created");
        let dir = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
        file.rewind()?;
        let keep = size - remove;
        let copied = io::copy(&mut (&mut file).take(keep), tmp.as_file_mut())?;
        ensure!(
            copied == keep && tmp.as_file().metadata()?.len() == keep,
            "short FLV copy"
        );
        tmp.as_file().sync_all()?;
        let end = file.metadata()?;
        ensure!(
            end.len() == size && end.modified()? == original.modified()?,
            "input changed while copying"
        );
        tmp.persist_noclobber(path)?;
    }
    Ok(remove)
}
