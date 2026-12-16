#![cfg_attr(windows, windows_subsystem = "windows")]

fn main() -> std::process::ExitCode {
    match streamcap::entry::run(true) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e:#}");
            #[cfg(windows)]
            if std::env::var("STREAMCAP_UI_SMOKE").as_deref() != Ok("1") {
                rfd::MessageDialog::new()
                    .set_title("StreamCap")
                    .set_level(rfd::MessageLevel::Error)
                    .set_description(format!("{e:#}"))
                    .show();
            }
            std::process::ExitCode::FAILURE
        }
    }
}
