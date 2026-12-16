use crate::{danmu, desktop, hooks, App};
use anyhow::{bail, ensure, Context, Result};
use clap::{Parser, Subcommand};
use serde_json::json;
use std::{
    io::Write,
    path::{Path, PathBuf},
    time::Duration,
};

#[derive(Parser)]
#[command(version, about = "StreamCap native live recorder")]
struct Args {
    /// Directory containing config.txt and rooms.json. Defaults to the executable directory.
    #[arg(long, global = true)]
    root: Option<PathBuf>,
    #[command(subcommand)]
    command: Option<Command>,
}
#[derive(Subcommand)]
enum Command {
    /// Run WebView2 and the monitor (falls back to local browser UI if WebView2 is unavailable).
    Gui,
    /// Run the loopback browser WebUI fallback directly without WebView2.
    Web {
        #[arg(long)]
        no_browser: bool,
    },
    /// Monitor enabled rooms until Ctrl+C (L lists rooms when cli_key_l is enabled).
    Monitor,
    /// Create missing settings and an empty room list without making network requests.
    Init,
    /// Validate existing settings and report media tool availability without writing or monitoring.
    Check,
    Rooms,
    List {
        room: Option<String>,
    },
    /// Resolve one public room. The room starts recording on the next monitor launch unless disabled.
    Add {
        input: String,
        #[arg(long, default_value = "")]
        platform: String,
        #[arg(long, default_value = "")]
        name: String,
        #[arg(long)]
        disabled: bool,
        #[arg(long)]
        no_danmu: bool,
        #[arg(long)]
        important: bool,
    },
    /// Render an existing source within the configured download directory.
    Render {
        video: PathBuf,
        #[arg(long,default_value="chat",value_parser=["chat","chat_plain","chat_image","chat_fx","marquee"])]
        mode: String,
        /// Native NVIDIA for supported chat styles, or a tested FFmpeg path.
        #[arg(long,default_value="auto",value_parser=["auto","benchmark","native","compat","nvenc","qsv","amf","cpu"])]
        engine: String,
        #[arg(long)]
        force: bool,
        /// Show FFmpeg console window during transcoding on Windows (overrides config.txt).
        #[arg(long)]
        show_ffmpeg_console: bool,
        /// Disable remote badge/emoji downloads; use built-in assets and local cache only.
        #[arg(long)]
        offline_assets: bool,
    },
    /// Inspect a finished FLV. Only write an exact de-duplicated copy if OUTPUT is supplied.
    RepairTail {
        input: PathBuf,
        output: Option<PathBuf>,
    },
    /// Recover gift records and distinct playback/sort events into a new XML.
    RebuildGifts {
        input: PathBuf,
        output: PathBuf,
        #[arg(long)]
        allow_truncated: bool,
    },
    /// Recreate chat XML from a *_all.xml archive.
    Rebuild {
        input: PathBuf,
        output: PathBuf,
        #[arg(long)]
        force: bool,
        /// Recover complete messages even if a crashed recording omitted </messages>.
        #[arg(long)]
        allow_truncated: bool,
    },
    /// Join recordings by timestamp. Use --danmu for burned copies or --pattern for explicit selection.
    Merge {
        #[arg(long, conflicts_with = "room", required_unless_present = "room")]
        input_dir: Option<PathBuf>,
        #[arg(long)]
        room: Option<String>,
        #[arg(long)]
        pattern: Option<String>,
        #[arg(long)]
        danmu: bool,
        #[arg(long)]
        output: Option<PathBuf>,
        #[arg(long)]
        reencode: bool,
        #[arg(long)]
        force: bool,
        /// Show FFmpeg console window during merge on Windows (overrides config.txt).
        #[arg(long)]
        show_ffmpeg_console: bool,
    },
}

pub fn run(gui_default: bool) -> Result<()> {
    let args = Args::parse();
    let cmd = args.command.unwrap_or(if gui_default && cfg!(windows) {
        Command::Gui
    } else {
        Command::Monitor
    });
    // Offline repairs do not open settings, initialize rooms or emit hooks.
    match &cmd {
        Command::RepairTail { input, output } => {
            let bytes = crate::tail::repair(input, output.as_deref())?;
            println!("{}", json!({"duplicate_bytes":bytes,"output":output}));
            return Ok(());
        }
        Command::RebuildGifts {
            input,
            output,
            allow_truncated,
        } => {
            let stats = danmu::rebuild_gifts(input, output, *allow_truncated)?;
            println!("{}", serde_json::to_string(&stats)?);
            return Ok(());
        }
        _ => (),
    }
    let root = match args.root {
        Some(dir) => std::path::absolute(dir)?,
        None => std::env::current_exe()?
            .parent()
            .context("no executable directory")?
            .to_owned(),
    };
    let smoke =
        matches!(cmd, Command::Gui) && std::env::var("STREAMCAP_UI_SMOKE").as_deref() == Ok("1");
    let read_only = matches!(cmd, Command::Check | Command::Rooms | Command::List { .. });
    let app = App::open(&root, !read_only)?;
    let _logs = if !read_only {
        std::fs::create_dir_all(root.join("logs"))?;
        let file = tracing_appender::rolling::Builder::new()
            .rotation(tracing_appender::rolling::Rotation::DAILY)
            .filename_prefix("streamcap")
            .filename_suffix("log")
            .max_log_files(31)
            .build(root.join("logs"))?;
        let (writer, guard) = tracing_appender::non_blocking(file);
        let level = if app.settings().debug {
            tracing::Level::DEBUG
        } else {
            tracing::Level::INFO
        };
        tracing_subscriber::fmt()
            .with_ansi(false)
            .with_writer(writer)
            .with_max_level(level)
            .init();
        Some(guard)
    } else {
        None
    };
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .worker_threads(4)
        .thread_name("streamcap")
        .build()?;
    let is_gui = matches!(cmd, Command::Gui | Command::Web { .. });
    if !read_only && !smoke {
        rt.block_on(async {
            app.emit_hook(hooks::Event::open(is_gui));
        });
    }
    let result = if matches!(cmd, Command::Gui) {
        if !smoke {
            rt.block_on(app.start())?;
            rt.block_on(async {
                app.emit_hook(hooks::Event::loaded(true));
            });
        }
        desktop::run(app.clone(), rt.handle().clone())
    } else {
        rt.block_on(dispatch(&app, cmd))
    };
    if let Err(ref error) = result {
        tracing::error!("{error:#}");
        if !read_only && !smoke {
            rt.block_on(async {
                app.emit_hook(hooks::Event::error(None, format!("{error:#}")));
            });
        }
    }
    if !smoke {
        rt.block_on(app.shutdown());
    }
    rt.shutdown_timeout(Duration::from_secs(5));
    result
}
async fn dispatch(app: &App, cmd: Command) -> Result<()> {
    match cmd {
        Command::RepairTail { .. } | Command::RebuildGifts { .. } => unreachable!(),
        Command::Gui => unreachable!(),
        Command::Web { no_browser } => {
            app.start().await?;
            app.emit_hook(hooks::Event::loaded(true));
            desktop::fallback::run_cli_web(app.clone(), !no_browser).await?;
        }
        Command::Init | Command::Check => {
            let tools = [app.binary("ffmpeg"), app.binary("ffprobe")];
            let valid = tools.iter().all(|p| p.is_file());
            let rooms = app.call("get_rooms", vec![]).await?;
            println!(
                "{}",
                json!({"version":env!("CARGO_PKG_VERSION"),"rooms":rooms.as_array().map_or(0,Vec::len),"download_dir":app.download(),"language":app.language(),"media_tools":tools,"media_ready":valid})
            );
            ensure!(
                !matches!(cmd, Command::Check) || valid,
                "ffmpeg or ffprobe not found"
            );
        }
        Command::Rooms => println!("{}", app.call("get_rooms", vec![]).await?),
        Command::List { room } => {
            println!("{}", app.call("get_recordings", vec![json!(room)]).await?)
        }
        Command::Add {
            input,
            platform,
            name,
            disabled,
            no_danmu,
            important,
        } => {
            let r = app
                .call(
                    "add_room_manual",
                    vec![
                        json!(name),
                        json!(input),
                        json!(!disabled),
                        json!(!no_danmu),
                        json!(important),
                        json!(platform),
                    ],
                )
                .await?;
            ensure!(r["ok"] == true, "{}", r["error"]);
            println!("{r}");
        }
        Command::Monitor => {
            app.start().await?;
            app.emit_hook(hooks::Event::loaded(false));
            let (send, mut rx) = tokio::sync::mpsc::channel(1);
            if app.settings().cli_key_l {
                std::thread::spawn(move || loop {
                    #[cfg(windows)]
                    let key = {
                        unsafe extern "C" {
                            fn _getch() -> i32;
                        }
                        let ch = unsafe { _getch() };
                        if ch < 0 {
                            break;
                        }
                        ch as u8
                    };
                    #[cfg(not(windows))]
                    let key = {
                        use std::io::Read;
                        let mut b = [0u8];
                        if std::io::stdin().read_exact(&mut b).is_err() {
                            break;
                        }
                        b[0]
                    };
                    if matches!(key, b'l' | b'L' | 3) && send.blocking_send(key).is_err() {
                        break;
                    }
                });
            }
            println!(
                "StreamCap {}: monitoring; Ctrl+C to stop.",
                env!("CARGO_PKG_VERSION")
            );
            let mut timer = tokio::time::interval(Duration::from_secs(3));
            let mut last = String::new();
            loop {
                tokio::select! {
                    res=tokio::signal::ctrl_c()=>{res?;break;},
                    Some(key)=rx.recv()=>{if key==3{break;}println!("{}",app.call("get_rooms",vec![]).await?);},
                    _=timer.tick()=>{let r=app.call("get_runtime_status",vec![]).await?;let text=format!("{} {}",r["label"],r["detail"]);if text!=last{println!("{text}");last=text;}}
                }
            }
        }
        Command::Render {
            video,
            mode,
            engine,
            force,
            show_ffmpeg_console,
            offline_assets,
        } => {
            let path = std::path::absolute(video)?;
            let cfg = app.settings();
            let id = app.submit_render_with_options(
                &path,
                &mode,
                force,
                show_ffmpeg_console || cfg.show_ffmpeg_console,
                !offline_assets && cfg.danmu_asset_download,
                &engine,
            )?;
            let mut previous = String::new();
            loop {
                // Register before inspecting status so completion cannot race this poll.
                let updated = app.task_notify().notified();
                let task = app.task(id);
                match task["status"].as_str() {
                    Some("done") => {
                        ensure!(
                            task["ok"] == true,
                            "{}",
                            task["error"].as_str().unwrap_or("render failed")
                        );
                        println!("{task}");
                        break;
                    }
                    Some("running") => {
                        let now = format!(
                            "{} {:.1}%",
                            task["phase"],
                            task["progress"].as_f64().unwrap_or(0.0)
                        );
                        if previous != now {
                            eprintln!("{now}");
                            previous = now;
                        }
                    }
                    _ => bail!("unknown render task"),
                }
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => bail!("cancelled"),
                    _ = updated => {}
                    _ = tokio::time::sleep(Duration::from_millis(250)) => {}
                }
            }
        }
        Command::Rebuild {
            input,
            output,
            force,
            allow_truncated,
        } => {
            ensure!(force || !output.try_exists()?, "output exists; use --force");
            let n = danmu::rebuild_with_options(&input, &output, allow_truncated)?;
            println!("{n} messages -> {}", output.display());
        }
        Command::Merge {
            input_dir,
            room,
            pattern,
            danmu,
            output,
            reencode,
            force,
            show_ffmpeg_console,
        } => {
            let (base_dir, files) = if let Some(p) = input_dir {
                let dir = std::path::absolute(p)?;
                let pat = pattern
                    .as_deref()
                    .unwrap_or(if danmu { "*_danmu.mp4" } else { "*.mp4" });
                let files = collect_video(&dir, pat, danmu || pattern.is_some())?;
                (dir, files)
            } else {
                let name = room.context("missing room")?;
                ensure!(crate::library::valid_room(&name), "invalid room");
                let room_dir = app.download().join(&name);
                if let Some(pat) = pattern.as_deref() {
                    let files = collect_flat(&room_dir, pat)?;
                    (room_dir, files)
                } else if danmu {
                    let direct = collect_flat(&room_dir, "*_danmu.mp4").unwrap_or_default();
                    if !direct.is_empty() {
                        (room_dir, direct)
                    } else {
                        let out_root = app.download().join("output").join(&name);
                        let nested = collect_isolated_danmu(&out_root)?;
                        (out_root, nested)
                    }
                } else {
                    let mp4 = collect_video(&room_dir, "*.mp4", false)?;
                    if !mp4.is_empty() {
                        (room_dir, mp4)
                    } else {
                        let flv = collect_flat(&room_dir, "*.flv")?;
                        (room_dir, flv)
                    }
                }
            };
            let show_console = show_ffmpeg_console || app.settings().show_ffmpeg_console;
            merge(
                &app.binary("ffmpeg"),
                &base_dir,
                files,
                output,
                reencode,
                force,
                show_console,
            )
            .await?;
        }
    }
    Ok(())
}
fn timestamp_sort_key(path: &Path) -> (u8, String, String) {
    static STAMP: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"\d{8}_\d{6}").unwrap());
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    let name = path.to_string_lossy().into_owned();
    if let Some(m) = STAMP.find(stem) {
        (0, m.as_str().to_owned(), name)
    } else {
        (1, String::new(), name)
    }
}
// Without an explicit selector, never treat a legacy burned copy as a source.
fn collect_video(dir: &Path, pattern: &str, explicit: bool) -> Result<Vec<PathBuf>> {
    let mut files = collect_flat(dir, pattern)?;
    if !explicit {
        files.retain(|p| {
            !p.file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_ascii_lowercase()
                .ends_with("_danmu.mp4")
        });
    }
    Ok(files)
}
fn collect_flat(dir: &Path, pattern: &str) -> Result<Vec<PathBuf>> {
    let matches = glob::Pattern::new(pattern)?;
    let mut files = vec![];
    for e in std::fs::read_dir(dir)? {
        let e = e?;
        let name = e.file_name();
        let Some(s) = name.to_str() else { continue };
        if e.file_type()?.is_file()
            && !s.starts_with("merged_")
            && matches.matches(s)
            && !s.contains(['\r', '\n'])
        {
            files.push(e.path());
        }
    }
    files.sort_by_cached_key(|p| timestamp_sort_key(p));
    Ok(files)
}
fn collect_isolated_danmu(out_room_dir: &Path) -> Result<Vec<PathBuf>> {
    let mut files = vec![];
    for e in std::fs::read_dir(out_room_dir)? {
        let e = e?;
        if !e.file_type()?.is_dir() {
            continue;
        }
        let sub = e.path();
        for f in std::fs::read_dir(&sub)? {
            let f = f?;
            let name = f.file_name();
            let Some(s) = name.to_str() else { continue };
            if f.file_type()?.is_file()
                && !s.starts_with("merged_")
                && s.ends_with("_danmu.mp4")
                && !s.contains(['\r', '\n'])
            {
                files.push(f.path());
            }
        }
    }
    files.sort_by_key(|p| timestamp_sort_key(p));
    Ok(files)
}
async fn merge(
    tool: &Path,
    dir: &Path,
    files: Vec<PathBuf>,
    output: Option<PathBuf>,
    reencode: bool,
    force: bool,
    show_console: bool,
) -> Result<()> {
    ensure!(tool.is_file(), "ffmpeg not found");
    let dir = std::path::absolute(dir)?;
    ensure!(!files.is_empty(), "no matching files");
    let ext = files[0].extension().context("file extension required")?;
    let dst = std::path::absolute(output.unwrap_or_else(|| {
        dir.join(format!(
            "merged_{}",
            chrono::Local::now().format("%Y%m%d_%H%M%S")
        ))
        .with_extension(ext)
    }))?;
    ensure!(!dst.try_exists()? || force, "output already exists");
    if let Ok(real) = dst.canonicalize() {
        ensure!(
            !files
                .iter()
                .any(|p| p.canonicalize().ok().as_ref() == Some(&real)),
            "refusing to overwrite input"
        );
    }
    let mut list = tempfile::NamedTempFile::new_in(&dir)?;
    for p in files {
        let rel = p.strip_prefix(&dir).unwrap_or(&p);
        let mut parts = Vec::new();
        for c in rel.components() {
            let s = c.as_os_str().to_str().context("non-UTF8 path")?;
            parts.push(s.replace('\'', "'\\''"));
        }
        writeln!(list, "file './{}'", parts.join("/"))?;
    }
    list.flush()?;
    let list = list.into_temp_path();
    let suffix = dst
        .extension()
        .and_then(|s| s.to_str())
        .context("missing output extension")?;
    ensure!(
        matches!(suffix, "mp4" | "flv" | "mkv" | "mov" | "ts"),
        "unsupported output format"
    );
    let dst_parent = dst.parent().context("missing folder")?;
    std::fs::create_dir_all(dst_parent)?;
    let tmp = tempfile::Builder::new()
        .suffix(&format!(".{suffix}"))
        .tempfile_in(dst_parent)?
        .into_temp_path();
    let mut cmd = tokio::process::Command::new(tool);
    #[cfg(windows)]
    {
        let flags = if show_console {
            0x0000_0010 // CREATE_NEW_CONSOLE
        } else {
            0x0800_0000 // CREATE_NO_WINDOW
        };
        cmd.creation_flags(flags);
    }
    #[cfg(not(windows))]
    let _ = show_console;
    cmd.kill_on_drop(true)
        .current_dir(&dir)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .args([
            "-hide_banner",
            "-nostdin",
            "-loglevel",
            "error",
            "-y",
            "-protocol_whitelist",
            "file",
            "-f",
            "concat",
            "-safe",
            "0",
            "-i",
        ])
        .arg(&list);
    if reencode {
        cmd.args(["-c:v", "libx264", "-threads", "3", "-c:a", "aac"]);
    } else {
        cmd.args(["-c", "copy"]);
    }
    let child = cmd.arg(&tmp).spawn()?;
    let out = tokio::select! {
        _ = tokio::signal::ctrl_c() => bail!("cancelled"),
        res = child.wait_with_output() => res?,
    };
    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
    ensure!(
        out.status.success() && tmp.metadata()?.len() > 0,
        if stderr.is_empty() {
            "merge failed".into()
        } else {
            format!("merge failed: {stderr}")
        }
    );
    if force {
        tmp.persist(&dst)?;
    } else {
        tmp.persist_noclobber(&dst)?;
    }
    println!("{}", dst.display());
    Ok(())
}
