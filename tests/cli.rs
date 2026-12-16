//! Exercise the actual console entry point with no live rooms or relay listeners.
use serde_json::Value;
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};
fn run(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_streamcap-cli"))
        .current_dir(root)
        .arg("--root")
        .arg(root)
        .args(args)
        .output()
        .unwrap()
}
fn json(out: Output) -> Value {
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}
#[test]
fn first_run_inventory_and_readonly_failure() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    assert!(!run(root, &["check"]).status.success());
    assert_eq!(root.read_dir().unwrap().count(), 0);
    assert_eq!(json(run(root, &["init"]))["rooms"], 0);
    assert_eq!(json(run(root, &["rooms"])), serde_json::json!([]));
    let folder = root.join("download/甲");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("clip.flv"), b"FLV").unwrap();
    fs::write(folder.join("clip.xml"), "<i/>").unwrap();
    let items = json(run(root, &["list", "甲"]));
    assert_eq!(items[0]["has_xml"], true);
    assert_eq!(items[0]["room"], "甲");
    fs::write(root.join("rooms.json"), "[").unwrap();
    assert!(!run(root, &["init"]).status.success());
    assert_eq!(fs::read(root.join("rooms.json")).unwrap(), b"[");
}
#[test]
fn rebuild_refuses_to_erase_existing_xml() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    fs::write(root.join("side_all.xml"), r#"<messages><m method="WebcastEmojiChatMessage" t="141" s="1.2">EgUaA+S4mRogaHR0cHM6Ly9pbWcvb2JqL3dlYmNhc3QvMTIzLndlYnA</m></messages>"#).unwrap();
    let args = ["rebuild", "side_all.xml", "chat.xml"];
    let result = run(root, &args);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let original = fs::read_to_string(root.join("chat.xml")).unwrap();
    assert!(original.contains("1.2,1,25"));
    assert!(!run(root, &args).status.success());
    assert_eq!(original, fs::read_to_string(root.join("chat.xml")).unwrap());

    fs::write(
        root.join("damaged_all.xml"),
        r#"<messages><m method="WebcastChatMessage">broken#</m></messages>"#,
    )
    .unwrap();
    let failed = run(root, &["rebuild", "damaged_all.xml", "chat.xml", "--force"]);
    assert!(!failed.status.success());
    assert_eq!(original, fs::read_to_string(root.join("chat.xml")).unwrap());
    fs::write(root.join("truncated_all.xml"), r#"<messages><m method="WebcastEmojiChatMessage" t="141" s="1.2">EgUaA+S4mRogaHR0cHM6Ly9pbWcvb2JqL3dlYmNhc3QvMTIzLndlYnA</m><m method="WebcastChatMessage">broken"#).unwrap();
    assert!(
        !run(root, &["rebuild", "truncated_all.xml", "recovered.xml"])
            .status
            .success()
    );
    assert!(!root.join("recovered.xml").exists());
    let recovered = run(
        root,
        &[
            "rebuild",
            "--allow-truncated",
            "truncated_all.xml",
            "recovered.xml",
        ],
    );
    assert!(
        recovered.status.success(),
        "{}",
        String::from_utf8_lossy(&recovered.stderr)
    );
    assert!(fs::read_to_string(root.join("recovered.xml"))
        .unwrap()
        .contains("1.2,1,25"));
}

#[test]
fn merge_room_isolated_danmu_and_check_configured_ffmpeg() {
    let tools = Path::new(env!("CARGO_MANIFEST_DIR")).join("third_party/ffmpeg");
    let ffmpeg = tools.join(format!("ffmpeg{}", std::env::consts::EXE_SUFFIX));
    if !ffmpeg.is_file() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    assert!(run(root, &["init"]).status.success());
    let cfg = fs::read_to_string(root.join("config.txt")).unwrap();
    let cfg = cfg.replace(
        "ffmpeg_path = ",
        &format!("ffmpeg_path = {}", tools.display()),
    );
    fs::write(root.join("config.txt"), cfg).unwrap();
    let check = json(run(root, &["check"]));
    assert_eq!(check["media_ready"], true);

    let out_a = root.join("download/output/測試/20261214_100000.flv");
    let out_b = root.join("download/output/測試/20261214_100100.flv");
    fs::create_dir_all(&out_a).unwrap();
    fs::create_dir_all(&out_b).unwrap();
    for (dir, name) in [
        (&out_a, "20261214_100000_danmu.mp4"),
        (&out_b, "20261214_100100_danmu.mp4"),
    ] {
        let status = Command::new(&ffmpeg)
            .args([
                "-hide_banner",
                "-nostdin",
                "-v",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "color=c=blue:s=160x120:r=10:d=1",
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
            ])
            .arg(dir.join(name))
            .status()
            .unwrap();
        assert!(status.success());
    }
    let merged_out = root.join("out/merged_danmu.mp4");
    let res = run(
        root,
        &[
            "merge",
            "--room",
            "測試",
            "--danmu",
            "--output",
            merged_out.to_str().unwrap(),
        ],
    );
    assert!(
        res.status.success(),
        "{}",
        String::from_utf8_lossy(&res.stderr)
    );
    assert!(merged_out.metadata().unwrap().len() > 0);
    assert!(!run(
        root,
        &[
            "merge",
            "--room",
            "測試",
            "--danmu",
            "--output",
            merged_out.to_str().unwrap(),
        ],
    )
    .status
    .success());
    // Failure to filter an old flat burned copy doubles the duration of the merged source.
    let clips = root.join("download/測試");
    fs::create_dir_all(&clips).unwrap();
    let clip = out_a.join("20261214_100000_danmu.mp4");
    fs::copy(&clip, clips.join("20261214_100000.mp4")).unwrap();
    fs::copy(&clip, clips.join("20261214_100000_danmu.mp4")).unwrap();
    let probe = tools.join(format!("ffprobe{}", std::env::consts::EXE_SUFFIX));
    for selector in [["--room", "測試"], ["--input-dir", "download/測試"]] {
        let res = run(
            root,
            &[
                "merge",
                selector[0],
                selector[1],
                "--output",
                "source.mp4",
                "--force",
            ],
        );
        assert!(
            res.status.success(),
            "{}",
            String::from_utf8_lossy(&res.stderr)
        );
        let meta = Command::new(&probe)
            .args([
                "-v",
                "error",
                "-show_entries",
                "format=duration",
                "-of",
                "json",
            ])
            .arg(root.join("source.mp4"))
            .output()
            .unwrap();
        let duration: f64 = json(meta)["format"]["duration"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap();
        assert!(
            (duration - 1.0).abs() < 0.01,
            "unexpected duration {duration}"
        );
    }
}

#[test]
fn lifecycle_log_and_cli_flags_work_offline() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    assert!(run(root, &["init"]).status.success());
    let cfg = fs::read_to_string(root.join("config.txt")).unwrap();
    let cfg = cfg.replace("lifecycle_log = ", "lifecycle_log = logs/lifecycle.jsonl");
    fs::write(root.join("config.txt"), cfg).unwrap();

    // Read-only rooms must not emit lifecycle events.
    assert!(run(root, &["rooms"]).status.success());
    assert!(!root.join("logs/lifecycle.jsonl").exists());

    // Non-read-only init emits open and close events.
    assert!(run(root, &["init"]).status.success());
    let log = fs::read_to_string(root.join("logs/lifecycle.jsonl")).unwrap();
    assert!(log.contains("\"event\":\"open\""));
    assert!(log.contains("\"event\":\"close\""));

    let help = run(root, &["render", "--help"]);
    assert!(help.status.success());
    let help_text = String::from_utf8_lossy(&help.stdout);
    assert!(help_text.contains("--show-ffmpeg-console"));
    assert!(help_text.contains("--offline-assets"));
}

#[test]
fn offline_repairs_never_create_app_state_or_clobber_files() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    fs::write(root.join("test.flv"), b"FLV").unwrap();
    assert_eq!(
        json(run(root, &["repair-tail", "test.flv"]))["duplicate_bytes"],
        0
    );
    assert!(!run(root, &["repair-tail", "test.flv", "copy.flv"])
        .status
        .success());
    assert!(!root.join("copy.flv").exists());
    fs::write(root.join("raw.xml"),r#"<messages><m method="WebcastLightGiftMessage" t="102" s="0.5" msg_id="1">OgIICg==</m><m>"#).unwrap();
    let args = ["rebuild-gifts", "raw.xml", "gifts.xml"];
    assert!(!run(root, &args).status.success());
    assert!(!root.join("gifts.xml").exists());
    assert_eq!(
        json(run(
            root,
            &["rebuild-gifts", "raw.xml", "gifts.xml", "--allow-truncated"]
        ))["light"],
        1
    );
    assert!(!run(root, &args).status.success());
    assert!(!root.join("rooms.json").exists());
    assert!(!root.join("logs").exists());
}
