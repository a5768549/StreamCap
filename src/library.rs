//! A source recording owns one namespace: <root>/{processing,output}/<room>/<file.ext>.
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    ffi::OsStr,
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

pub fn valid_room(name: &str) -> bool {
    let stem = name
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end()
        .to_ascii_lowercase();
    !name.is_empty()
        && !name.ends_with(['.', ' '])
        && !name.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|'])
        && !name.chars().any(char::is_control)
        && !matches!(
            name.to_ascii_lowercase().as_str(),
            "processing" | "output" | ".cache"
        )
        && !matches!(
            stem.as_str(),
            "con" | "prn" | "aux" | "nul" | "conin$" | "conout$"
        )
        && !((stem.starts_with("com") || stem.starts_with("lpt"))
            && stem.chars().count() == 4
            && stem.ends_with(['1', '2', '3', '4', '5', '6', '7', '8', '9', '¹', '²', '³']))
}
fn regular(path: &Path) -> Result<bool> {
    let m = match path.symlink_metadata() {
        Ok(m) => m,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e.into()),
    };
    ensure!(!m.file_type().is_symlink(), "symlink not permitted");
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // Reject mount points and symbolic links, but allow ordinary OneDrive placeholders.
        if m.file_attributes() & 0x400 != 0 {
            let actual = path.canonicalize()?;
            let parent = path.parent().context("invalid directory")?.canonicalize()?;
            ensure!(
                actual.parent() == Some(parent.as_path()) && actual.file_name() == path.file_name(),
                "redirected path"
            );
        }
    }
    Ok(true)
}
fn under(root: &Path, relative: &Path) -> Result<PathBuf> {
    let mut p = root.to_owned();
    for piece in relative.components() {
        let std::path::Component::Normal(name) = piece else {
            anyhow::bail!("invalid path")
        };
        p.push(name);
        regular(&p)?;
    }
    Ok(p)
}
pub fn room_dir(root: &Path, name: &str) -> Result<PathBuf> {
    ensure!(valid_room(name), "invalid room folder: {name}");
    let dir = under(root, Path::new(name))?;
    fs::create_dir_all(&dir)?;
    ensure!(
        dir.canonicalize()?.parent() == Some(root.canonicalize()?.as_path()),
        "invalid room folder"
    );
    Ok(dir)
}
fn is_video(p: &Path) -> bool {
    matches!(
        p.extension()
            .and_then(OsStr::to_str)
            .unwrap_or_default()
            .to_ascii_lowercase()
            .as_str(),
        "mp4" | "flv"
    ) && !p
        .to_string_lossy()
        .to_ascii_lowercase()
        .ends_with("_danmu.mp4")
}
fn name(p: &Path) -> Result<&str> {
    p.file_name()
        .and_then(OsStr::to_str)
        .context("invalid filename")
}
fn stem(p: &Path) -> Result<&str> {
    p.file_stem()
        .and_then(OsStr::to_str)
        .context("invalid stem")
}

#[derive(Debug)]
pub struct Recording {
    pub video: PathBuf,
    pub processing: PathBuf,
    pub output: PathBuf,
}
impl Recording {
    pub fn get(root: &Path, source: &Path) -> Result<Self> {
        let inside = source.strip_prefix(root).context("invalid path")?;
        ensure!(
            inside.components().count() == 2
                && valid_room(name(inside.parent().context("missing room")?)?)
                && is_video(source)
                && valid_room(name(source)?),
            "invalid path"
        );
        let video = under(root, inside)?;
        ensure!(video.is_file(), "not found");
        ensure!(
            video
                .canonicalize()?
                .strip_prefix(root.canonicalize()?)?
                .components()
                .count()
                == 2,
            "invalid path"
        );
        Ok(Self {
            video,
            processing: under(root, &Path::new("processing").join(inside))?,
            output: under(root, &Path::new("output").join(inside))?,
        })
    }
    pub fn prepare(&self) -> Result<()> {
        let xml = self.video.with_extension("xml");
        ensure!(regular(&xml)? && xml.is_file(), "no xml");
        for dir in [&self.processing, &self.output] {
            fs::create_dir_all(dir)?;
            // Do not let a previously planted junction redirect a renderer's writes.
            let mut todo = vec![dir.to_owned()];
            while let Some(d) = todo.pop() {
                for item in fs::read_dir(d)? {
                    let p = item?.path();
                    regular(&p)?;
                    if p.is_dir() {
                        todo.push(p);
                    }
                }
            }
        }
        Ok(())
    }
    pub fn delete(self) -> Result<usize> {
        let base = stem(&self.video)?;
        let mut files = vec![
            self.processing.join(format!("{base}.ass")),
            self.output.join(format!("{base}_danmu.mp4")),
        ];
        let mut shared = false;
        for entry in fs::read_dir(self.video.parent().unwrap())? {
            let p = entry?.path();
            if is_video(&p)
                && stem(&p)?.to_lowercase() == base.to_lowercase()
                && p.canonicalize()? != self.video.canonicalize()?
            {
                shared = true;
                break;
            }
        }
        if !shared {
            for suffix in [".xml", "_all.xml", "_gift.xml"] {
                files.push(self.video.with_file_name(format!("{base}{suffix}")));
            }
        }
        for (dir, ext) in [(&self.processing, "ass"), (&self.output, "mp4")] {
            if dir.is_dir() {
                for item in fs::read_dir(dir)? {
                    let p = item?.path();
                    if name(&p)?.starts_with(&format!("{base}_danmu_"))
                        && p.extension() == Some(OsStr::new(ext))
                    {
                        files.push(p);
                    }
                }
            }
        }
        files.push(self.video);
        let mut verified = vec![];
        for p in files {
            if regular(&p)? {
                ensure!(p.is_file(), "invalid related path");
                verified.push(p);
            }
        }
        for p in &verified {
            fs::remove_file(p).with_context(|| format!("delete {}", p.display()))?;
        }
        Ok(verified.len())
    }
}

pub fn list(root: &Path, filter: &str) -> Result<Value> {
    if !root.try_exists()? {
        return Ok(json!([]));
    }
    let mut entries = vec![];
    let mut counts = HashMap::new();
    for d in fs::read_dir(root)? {
        let room = d?.path();
        if !room.is_dir() || !valid_room(name(&room)?) || !regular(&room).unwrap_or(false) {
            continue;
        }
        for f in fs::read_dir(&room)? {
            let video = f?.path();
            if !is_video(&video) || !video.is_file() {
                continue;
            }
            if let Ok(rec) = Recording::get(root, &video) {
                *counts.entry(stem(&video)?.to_lowercase()).or_insert(0usize) += 1;
                if filter.is_empty() || filter == "全部" || name(&room)? == filter {
                    entries.push(rec);
                }
            }
        }
    }
    entries.sort_by(|a, b| {
        a.video
            .file_name()
            .cmp(&b.video.file_name())
            .then(a.video.cmp(&b.video))
    });
    let mut items = vec![];
    for rec in entries {
        let p = &rec.video;
        let base = stem(p)?;
        let unique = counts[&base.to_lowercase()] == 1;
        let ass = format!("{base}.ass");
        let mp4 = format!("{base}_danmu.mp4");
        items.push(json!({"name":name(p)?,"room":name(p.parent().unwrap())?,"path":p,"has_xml":p.with_extension("xml").is_file(),
            "has_ass":rec.processing.join(&ass).is_file() || (unique && root.join("processing").join(ass).is_file()),
            "has_danmu_mp4":rec.output.join(&mp4).is_file() || (unique && root.join("output").join(mp4).is_file())}));
    }
    Ok(Value::Array(items))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn isolate_files() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path();
        for n in [
            "../x",
            ".",
            "..",
            "LPT1.txt",
            "abc:stream",
            "OUTPUT",
            "x.",
            "a\\b",
            "C:\\x",
        ] {
            assert!(room_dir(root, n).is_err(), "{n}");
        }
        let a = room_dir(root, "甲")?.join("[1].flv");
        let b = room_dir(root, "乙")?.join("[1].flv");
        let c = a.with_extension("mp4");
        for p in [&a, &b, &c] {
            fs::write(p, b"data")?;
            fs::write(p.with_extension("xml"), "<i/>")?;
        }
        let rec = Recording::get(root, &a)?;
        rec.prepare()?;
        let legacy = root.join("output/[1]_danmu.mp4");
        fs::write(&legacy, b"old")?;
        let part = rec.output.join("[1]_danmu_01.mp4");
        fs::write(&part, b"part")?;
        assert_eq!(list(root, "全部")?.as_array().unwrap().len(), 3);
        assert_eq!(list(root, "乙")?[0]["has_danmu_mp4"], false);
        assert!(Recording::get(root, &legacy).is_err());
        assert_eq!(rec.delete()?, 2);
        assert!(!part.exists());
        assert!(a.with_extension("xml").exists() && c.exists() && b.exists());
        Recording::get(root, &c)?.delete()?;
        assert_eq!(list(root, "乙")?[0]["has_danmu_mp4"], true);
        assert!(legacy.exists());
        Ok(())
    }
    #[cfg(unix)]
    #[test]
    fn reject_linked_sidecar_before_delete() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let p = room_dir(tmp.path(), "room")?.join("file.flv");
        fs::write(&p, b"data")?;
        std::os::unix::fs::symlink(&p, p.with_extension("xml"))?;
        assert!(Recording::get(tmp.path(), &p)?.delete().is_err());
        assert!(p.exists());
        Ok(())
    }
}
