//! SCR1: bounded in-memory badge/emoji textures and one layout per message.
//! No path strings or untrusted font commands are interpreted here.
use anyhow::{ensure, Context, Result};
use std::{
    fs::File,
    io::{BufReader, Read},
    path::Path,
    sync::Arc,
};

pub struct Sprite {
    pub w: usize,
    pub h: usize,
    pub rgba: Vec<u8>,
}
#[derive(Clone)]
pub struct Placed {
    pub image: Arc<Sprite>,
    pub x: usize,
    pub y: usize,
}
pub struct Line {
    pub at: u32,
    pub width: usize,
    pub height: usize,
    pub offset: usize,
    pub chars: Vec<(char, bool)>,
    pub images: Vec<Placed>,
}
pub struct Scene {
    pub effects: Option<crate::effects::Effects>,
    pub lines: Vec<Line>,
    pub dims: (u16, u16),
}
pub(crate) fn num(r: &mut impl Read) -> Result<usize> {
    let mut b = [0; 4];
    r.read_exact(&mut b)?;
    Ok(u32::from_le_bytes(b) as usize)
}
fn styled(mut s: &str) -> Result<Vec<(char, bool)>> {
    let mut name = false;
    let mut out = Vec::new();
    while !s.is_empty() {
        if let Some(t) = s.strip_prefix(r"{\c&HFFE78C&}") {
            name = true;
            s = t;
            continue;
        }
        if let Some(t) = s.strip_prefix(r"{\c&H00FFFFFF&}") {
            name = false;
            s = t;
            continue;
        }
        let c = s.chars().next().unwrap();
        s = &s[c.len_utf8()..];
        ensure!(!c.is_control(), "control in chat text");
        let v = if c == '\\' {
            let esc = s.chars().next().context("truncated escape")?;
            s = &s[esc.len_utf8()..];
            match esc {
                'N' => '\n',
                'i' => '\0',
                '\\' | '{' | '}' => esc,
                _ => anyhow::bail!("unknown escape"),
            }
        } else {
            c
        };
        out.push((v, name));
    }
    Ok(out)
}
pub fn read(path: &Path) -> Result<Scene> {
    let file = File::open(path)?;
    ensure!(
        file.metadata()?.len() <= 208 * 1024 * 1024,
        "scene too large"
    );
    parse(BufReader::new(file))
}
fn parse(mut f: impl Read) -> Result<Scene> {
    let mut magic = [0; 4];
    f.read_exact(&mut magic)?;
    ensure!(
        &magic == b"SCR1" || &magic == b"SCR2",
        "scene version mismatch"
    );
    let w = num(&mut f)?;
    let h = num(&mut f)?;
    let n = num(&mut f)?;
    ensure!(
        (320..=1920).contains(&w) && (320..=1920).contains(&h) && n <= 200_000,
        "invalid scene bounds"
    );
    let mut textures = Vec::new();
    let mut total = 0;
    loop {
        let width = num(&mut f)?;
        if width == 0 {
            break;
        }
        let height = num(&mut f)?;
        ensure!(
            width <= 16500 && matches!(height, 32 | 36 | 48) && textures.len() < 16384,
            "invalid texture"
        );
        let len = width * height * 4;
        total += len;
        ensure!(total <= 96 * 1024 * 1024, "texture budget exceeded");
        let mut rgba = vec![0; len];
        f.read_exact(&mut rgba)?;
        textures.push(Arc::new(Sprite {
            w: width,
            h: height,
            rgba,
        }));
    }
    let mut lines = Vec::new();
    let mut prior = 0;
    let mut mem = 0;
    for _ in 0..n {
        let at = num(&mut f)? as u32;
        let width = num(&mut f)?;
        let height = num(&mut f)?;
        let offset = num(&mut f)?;
        let len = num(&mut f)?;
        let count = num(&mut f)?;
        ensure!(
            at >= prior
                && width <= 32768
                && (1..=h - 20).contains(&height)
                && offset <= w
                && len <= 32768
                && count <= 256,
            "invalid row"
        );
        mem += len * 8 + count * 32 + 128;
        ensure!(mem <= 128 * 1024 * 1024, "row budget exceeded");
        let mut text = vec![0; len];
        f.read_exact(&mut text)?;
        let chars = styled(std::str::from_utf8(&text)?)?;
        let mut images = Vec::new();
        for _ in 0..count {
            let idx = num(&mut f)?;
            let x = num(&mut f)?;
            let y = num(&mut f)?;
            let image = Arc::clone(textures.get(idx).context("unknown sprite")?);
            ensure!(x < w && y + image.h <= height, "invalid picture bounds");
            images.push(Placed { image, x, y });
        }
        ensure!(
            chars.iter().filter(|c| c.0 == '\0').count()
                == images.iter().filter(|i| i.image.h == 36).count(),
            "missing inline image"
        );
        lines.push(Line {
            at,
            width,
            height,
            offset,
            chars,
            images,
        });
        prior = at;
    }
    let effects = if &magic == b"SCR2" {
        Some(crate::effects::read(&mut f, &lines)?)
    } else {
        None
    };
    ensure!(f.read(&mut [0])? == 0, "trailing scene bytes");
    Ok(Scene {
        effects,
        lines,
        dims: (w as u16, h as u16),
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn escapes_are_literal() {
        assert_eq!(
            styled(r"{\c&HFFE78C&}A{\c&H00FFFFFF&}\i\\i\N\{").unwrap(),
            vec![
                ('A', true),
                ('\0', false),
                ('\\', false),
                ('i', false),
                ('\n', false),
                ('{', false)
            ]
        );
    }
    #[test]
    fn truncated_and_malformed() {
        let mut p = b"SCR1".to_vec();
        for n in [1080u32, 1920, 1, 1, 36] {
            p.extend(n.to_le_bytes());
        }
        p.extend([255; 144]);
        for n in [0u32, 2, 50, 36, 0, 2, 1] {
            p.extend(n.to_le_bytes());
        }
        p.extend(b"\\i");
        p.extend([0; 12]);
        assert_eq!(parse(p.as_slice()).unwrap().lines.len(), 1);
        for n in 0..p.len() {
            assert!(parse(&p[..n]).is_err());
        }
        let idx = p.len() - 12;
        p[idx] = 1;
        assert!(parse(p.as_slice()).is_err());
    }
}
