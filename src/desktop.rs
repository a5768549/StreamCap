//! Main-thread GUI, native dialogs, and loopback browser fallback when WebView2 is unavailable.
use std::path::{Path, PathBuf};

mod assets;
pub mod fallback;
#[cfg(windows)]
mod protocol;
#[cfg(windows)]
mod webview;
#[cfg(windows)]
pub use webview::run;

#[cfg(windows)]
pub fn choose_folder(initial: &Path) -> Option<PathBuf> {
    let mut dialog = rfd::FileDialog::new();
    if initial.is_dir() {
        dialog = dialog.set_directory(initial);
    }
    dialog.pick_folder()
}

#[cfg(windows)]
pub fn notify(title: &str, message: &str) -> bool {
    use winrt_toast_reborn::{register, Toast, ToastManager};

    const APP_ID: &str = "DouyinLiveRecorder.Toast";
    // Register on demand, never during UI startup or the smoke test. WinRT builds
    // XML text nodes directly; titles and room names are not shell commands.
    let mut toast = Toast::new();
    toast.text1(title).text2(message);
    let result = register(APP_ID, "抖音直播录屏", None)
        .and_then(|()| ToastManager::new(APP_ID).show(&toast));
    if let Err(error) = result {
        tracing::warn!(%error, "Windows toast failed");
        return false;
    }
    true
}

#[cfg(not(windows))]
pub fn run(app: crate::App, rt: tokio::runtime::Handle) -> anyhow::Result<()> {
    rt.block_on(fallback::run_cli_web(app, true))
}

#[cfg(not(windows))]
pub fn choose_folder(_: &Path) -> Option<PathBuf> {
    None
}

#[cfg(not(windows))]
pub fn notify(_: &str, _: &str) -> bool {
    false
}
