//! Legacy UTF-8 key/value settings and room lists. Never overwrite damaged input.
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::HashSet,
    fs,
    io::Write,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    pub debug: bool,
    pub check_period: u64,
    pub check_period_random_offset: u64,
    pub important_check_period: u64,
    pub important_check_period_random_offset: u64,
    pub check_threads: usize,
    pub check_wait: f64,
    pub cli_key_l: bool,
    pub language: String,
    pub download_dir: String,
    pub show_ffmpeg_console: bool,
    pub relay_enable: bool,
    pub relay_port: u16,
    pub relay_bind: String,
    pub wechat_relay_enable: bool,
    pub wechat_relay_port: u16,
    pub wechat_relay_bind: String,
    pub danmu_overlay_enable: bool,
    pub danmu_overlay_port: u16,
    pub danmu_overlay_bind: String,
    pub ffmpeg_path: String,
    pub danmu_asset_download: bool,
    pub auto_render_danmu: bool,
    pub auto_render_mode: String,
    pub lifecycle_log: String,
    pub lifecycle_webhook: String,
    pub lifecycle_command: String,
    pub wechat_relay_source: String,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            debug: false,
            check_period: 8,
            check_period_random_offset: 2,
            important_check_period: 2,
            important_check_period_random_offset: 1,
            check_threads: 2,
            check_wait: 0.2,
            cli_key_l: false,
            language: "zh-Hans".into(),
            download_dir: "download".into(),
            show_ffmpeg_console: false,
            relay_enable: false,
            relay_port: 8090,
            relay_bind: "0.0.0.0".into(),
            wechat_relay_enable: false,
            wechat_relay_port: 8092,
            wechat_relay_bind: "127.0.0.1".into(),
            danmu_overlay_enable: false,
            danmu_overlay_port: 8091,
            danmu_overlay_bind: "127.0.0.1".into(),
            ffmpeg_path: String::new(),
            danmu_asset_download: true,
            auto_render_danmu: false,
            auto_render_mode: "chat".into(),
            lifecycle_log: String::new(),
            lifecycle_webhook: String::new(),
            lifecycle_command: String::new(),
            wechat_relay_source: String::new(),
        }
    }
}
fn key_value(line: &str) -> Option<(&str, &str)> {
    let line = line.trim_start_matches('\u{feff}').trim();
    if line.starts_with('#') {
        return None;
    }
    line.split_once('=').map(|(k, v)| (k.trim(), v.trim()))
}
impl Settings {
    pub fn parse(text: &str) -> Result<Self> {
        let mut data = serde_json::to_value(Self::default())?;
        for (key, s) in text.lines().filter_map(key_value) {
            let Some(v) = data.get_mut(key) else { continue };
            *v = match &*v {
                Value::Bool(_) => Value::Bool(
                    s.to_ascii_lowercase()
                        .parse()
                        .with_context(|| format!("invalid boolean: {key}"))?,
                ),
                Value::Number(_) => Value::Number(
                    s.parse()
                        .with_context(|| format!("invalid number: {key}"))?,
                ),
                _ => s.into(),
            };
        }
        let mut cfg: Self = serde_json::from_value(data)?;
        if cfg.download_dir.is_empty() {
            cfg.download_dir = "download".into()
        }
        cfg.validate()?;
        Ok(cfg)
    }
    pub fn validate(&self) -> Result<()> {
        ensure!(
            (1..=256).contains(&self.check_threads) && (0.0..=3600.0).contains(&self.check_wait),
            "invalid monitor limits"
        );
        for v in [
            self.check_period,
            self.important_check_period,
            self.check_period_random_offset,
            self.important_check_period_random_offset,
        ] {
            ensure!(v <= 31_536_000, "invalid polling period");
        }
        for (host, port) in [
            (&self.relay_bind, self.relay_port),
            (&self.danmu_overlay_bind, self.danmu_overlay_port),
            (&self.wechat_relay_bind, self.wechat_relay_port),
        ] {
            ensure!(
                port != 0
                    && (host == "localhost"
                        || host
                            .trim_matches(['[', ']'])
                            .parse::<std::net::IpAddr>()
                            .is_ok()),
                "invalid listen address: {host}:{port}"
            );
        }
        for v in [
            &self.language,
            &self.download_dir,
            &self.ffmpeg_path,
            &self.auto_render_mode,
            &self.lifecycle_log,
            &self.lifecycle_webhook,
            &self.lifecycle_command,
            &self.wechat_relay_source,
        ] {
            ensure!(
                !v.contains(['\n', '\r', '\0']),
                "invalid multi-line setting"
            );
        }
        ensure!(
            matches!(
                self.auto_render_mode.as_str(),
                "chat" | "chat_plain" | "chat_image" | "marquee" | "chat_fx"
            ),
            "invalid auto_render_mode"
        );
        Ok(())
    }
    pub fn download(&self, root: &Path) -> PathBuf {
        root.join(&self.download_dir)
    }
    pub fn binary(&self, root: &Path, name: &str) -> PathBuf {
        let file = format!("{name}{}", std::env::consts::EXE_SUFFIX);
        let mut paths = Vec::new();
        if !self.ffmpeg_path.is_empty() {
            let mut dir = root.join(&self.ffmpeg_path);
            if dir.is_file() {
                dir.pop();
            }
            paths.push(dir);
        }
        let exe = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(Path::to_owned));
        for dir in std::iter::once(root.to_owned()).chain(exe) {
            paths.extend([
                dir.clone(),
                dir.join("_internal"),
                dir.join("third_party/ffmpeg"),
                dir.join("ffmpeg"),
            ]);
        }
        if let Some(path) = std::env::var_os("PATH") {
            paths.extend(std::env::split_paths(&path));
        }
        paths
            .into_iter()
            .map(|p| p.join(&file))
            .find(|p| p.is_file())
            .unwrap_or_else(|| root.join(file))
    }
    fn document(&self, old: &str) -> Result<String> {
        self.validate()?;
        let vals = serde_json::to_value(self)?;
        let vals = vals.as_object().unwrap();
        let nl = if old.contains("\r\n") { "\r\n" } else { "\n" };
        let mut text = String::new();
        let mut seen = HashSet::new();
        let print = |v: &Value| {
            v.as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| v.to_string())
        };
        if old.starts_with('\u{feff}') {
            text.push('\u{feff}');
        }
        for line in old.trim_start_matches('\u{feff}').lines() {
            if let Some((k, _)) = key_value(line).filter(|(k, _)| vals.contains_key(*k)) {
                seen.insert(k);
                text.push_str(&format!("{k} = {}", print(&vals[k])));
            } else {
                text.push_str(line);
            }
            text.push_str(nl);
        }
        for (k, v) in vals {
            if !seen.contains(k.as_str()) {
                text.push_str(&format!("{k} = {}{nl}", print(v)));
            }
        }
        Ok(text)
    }
}
fn id<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    match Value::deserialize(d)? {
        Value::String(s) => Ok(s),
        Value::Number(n) => Ok(n.to_string()),
        Value::Null => Ok(String::new()),
        _ => Err(serde::de::Error::custom("invalid room id")),
    }
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default)]
pub struct Room {
    #[serde(deserialize_with = "id")]
    pub id: String,
    pub name: String,
    pub auto_record: bool,
    pub record_danmu: bool,
    pub important: bool,
    pub user_sec_id: Option<String>,
    pub platform: String,
    pub source_url: Option<String>,
    #[serde(deserialize_with = "id")]
    pub source_id: String,
    #[serde(flatten)]
    pub extra: serde_json::Map<String, Value>,
}
impl Default for Room {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            auto_record: true,
            record_danmu: true,
            important: false,
            user_sec_id: None,
            platform: "douyin".into(),
            source_url: None,
            source_id: String::new(),
            extra: Default::default(),
        }
    }
}
impl Room {
    pub fn normalize(&mut self) -> Result<()> {
        ensure!(
            !self.id.trim().is_empty() && !self.name.trim().is_empty(),
            "missing room id or name"
        );
        if self.source_id.is_empty() {
            self.source_id.clone_from(&self.id);
        }
        self.platform.make_ascii_lowercase();
        if self.platform.is_empty() {
            self.platform = "douyin".into();
        }
        if self.platform != "douyin" {
            self.record_danmu = false;
        }
        Ok(())
    }
}
fn atomic(path: &Path, data: &[u8]) -> Result<()> {
    let mut tmp = tempfile::NamedTempFile::new_in(path.parent().context("missing parent")?)?;
    tmp.write_all(data)?;
    tmp.as_file().sync_all()?;
    tmp.persist(path)?;
    Ok(())
}
fn read(path: &Path, default: &str, create: bool) -> Result<String> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && create => {
            atomic(path, default.as_bytes())?;
            Ok(default.into())
        }
        Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
    }
}
/// Disk writes precede publishing the new state, so a failed save never starts a worker.
pub struct Store {
    pub root: PathBuf,
    pub cfg: Settings,
    pub rooms: Vec<Room>,
    settings_text: String,
    rooms_text: String,
    _lock: Option<fs::File>,
}
impl Store {
    pub fn open(root: &Path, create: bool) -> Result<Self> {
        let lock = if create {
            fs::create_dir_all(root)?;
            let lock = fs::File::options()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(root.join(".streamcap.lock"))?;
            fs2::FileExt::try_lock_exclusive(&lock)
                .context("StreamCap is already using this directory")?;
            Some(lock)
        } else {
            None
        };
        let root = std::path::absolute(root)?;
        let settings_text = read(
            &root.join("config.txt"),
            &Settings::default().document("")?,
            create,
        )?;
        let cfg = Settings::parse(&settings_text).context("config.txt")?;
        let rooms_text = read(&root.join("rooms.json"), "[]", create)?;
        let mut rooms: Vec<Room> = serde_json::from_str(rooms_text.trim_start_matches('\u{feff}'))
            .context("rooms.json")?;
        let mut ids = HashSet::new();
        for r in &mut rooms {
            r.normalize()?;
            ensure!(ids.insert(r.id.clone()), "duplicate room {}", r.id);
        }
        Ok(Self {
            root,
            cfg,
            rooms,
            settings_text,
            rooms_text,
            _lock: lock,
        })
    }
    pub fn save_settings(&mut self, cfg: Settings) -> Result<()> {
        let path = self.root.join("config.txt");
        ensure!(
            self._lock.is_some() && fs::read_to_string(&path)? == self.settings_text,
            "config.txt changed externally or read only"
        );
        let text = cfg.document(&self.settings_text)?;
        atomic(&path, text.as_bytes())?;
        self.cfg = cfg;
        self.settings_text = text;
        Ok(())
    }
    pub fn change_rooms<T>(
        &mut self,
        mutate: impl FnOnce(&mut Vec<Room>) -> Result<T>,
    ) -> Result<T> {
        let mut next = self.rooms.clone();
        let result = mutate(&mut next)?;
        if next != self.rooms {
            let path = self.root.join("rooms.json");
            if self._lock.is_none() || fs::read_to_string(&path)? != self.rooms_text {
                bail!("rooms.json changed externally or read only");
            }
            let mut ids = HashSet::new();
            for room in &mut next {
                room.normalize()?;
                ensure!(ids.insert(room.id.clone()), "房间已存在");
            }
            let text = serde_json::to_string_pretty(&next)?;
            atomic(&path, text.as_bytes())?;
            self.rooms_text = text;
            self.rooms = next;
        }
        Ok(result)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn comments_bom_and_extensions_survive() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let p = dir.path();
        fs::write(
            p.join("config.txt"),
            "\u{feff}# comment\r\ndebug=True\r\ncustom=abc\r\ndownload_dir=x=y\r\n",
        )?;
        fs::write(
            p.join("rooms.json"),
            "\u{feff}[{\"id\":42,\"name\":\"中文\",\"custom\":7}]",
        )?;
        let mut s = Store::open(p, true)?;
        assert!(s.cfg.debug);
        assert_eq!(s.cfg.download_dir, "x=y");
        assert!(Store::open(p, true).is_err());
        assert_eq!(s.rooms[0].source_id, "42");
        assert!(s.rooms[0].record_danmu);
        s.change_rooms(|v| {
            v[0].important = true;
            Ok(())
        })?;
        s.save_settings(Settings {
            language: "zh-Hant".into(),
            ..s.cfg.clone()
        })?;
        drop(s);
        let s = Store::open(p, false)?;
        assert!(s.settings_text.contains("custom=abc\r\n"));
        assert!(s.settings_text.starts_with("\u{feff}# comment"));
        assert_eq!(s.rooms[0].extra["custom"], 7);
        assert!(s.rooms[0].important);
        assert_eq!(s.cfg.language, "zh-Hant");
        Ok(())
    }
    #[test]
    fn refuse_external_changes() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let p = dir.path();
        let mut s = Store::open(p, true)?;
        fs::write(p.join("rooms.json"), "[")?;
        assert!(s
            .change_rooms(|v| {
                v.push(Room {
                    id: "1".into(),
                    name: "room".into(),
                    ..Room::default()
                });
                Ok(())
            })
            .is_err());
        assert!(s.rooms.is_empty());
        assert!(Store::open(p, false).is_err());
        assert_eq!(fs::read_to_string(p.join("rooms.json"))?, "[");
        Ok(())
    }
}
