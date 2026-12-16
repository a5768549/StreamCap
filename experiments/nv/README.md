# StreamCap Native Engine — Windows x64 lab only

The Windows desktop candidate launches its sibling NV30 helper and requires FFmpeg/FFprobe for compatibility and timeline checks. Use finished FLV with fixed AVC/AAC headers and a new destination. Only verified duplicate suffixes are skipped, without modifying the input. Desktop requests `--kbps 2000` and `--frames` (at most one frame of correction). `--engine auto` prefers NV30 on compatible chat sources. Calibration (`benchmark`) is plain-only and session-local. Other choices: `native`, `nvenc`, `qsv`, `amf`, `cpu`, `compat`.

## Pure Rust stream copy

From the repository root, `cargo build --locked --release --bin native`, `cargo test --locked --bin native`. Run `native.exe input.flv new.mp4`. This does not re-encode audio/video, burn captions, repair duplicate tails, or invoke FFmpeg. Index memory grows with packet count (4 million packets per track limit). Use 1 or 2 channel AAC-LC, 1024-sample frames and 8–48 kHz.

## GPU experiment

MSVC x64 and Rust. Set `SC_NV_HEADERS` to `include/ffnvcodec` from [nv-codec-headers n13.0.19.0](https://github.com/FFmpeg/nv-codec-headers/tree/n13.0.19.0/include/ffnvcodec). Run `cargo build --release --locked --manifest-path experiments/nv/Cargo.toml` and `cargo test --locked --manifest-path experiments/nv/Cargo.toml`. Runtime requires an NVIDIA Windows driver supporting SDK 13 and CUDA, not FFmpeg, Python, nvcc or libass. The C++ ABI bridge loads the driver DLLs from System32. Only with captions does the driver JIT the inline PTX kernel. `streamcap-nv-lab.exe` is packaged as `StreamCap-NV30.exe`.

```powershell
.\StreamCap-NV30.exe input.flv new.mp4 60 --xml chat.xml
.\StreamCap-NV30.exe input.flv new-folder 60 --xml chat.xml --split 90
```

`60` is the input nominal frame rate. The output is always 30 Hz, H.264 P4 HQ VBR 6/12 Mbps (no B frames), with copied AAC. Optional `--sync` disables asynchronous NVENC completion events and extra CUDA staging. `--split` accepts 2–3600 seconds and a new directory, forces IDR at boundaries and writes independently playable parts. A tail below one second stays in the previous part. The directory becomes visible only after successful completion; no resume. AAC packets are indivisible, so reconstruction should place parts at the requested segment interval, not the individual container durations. Omit `--split` for an uninterrupted MP4. Never overwrite an existing path.

The Rust preflight reads the FLV once to validate DTS, measure presentation order and build the per-picture 30 Hz plan. The render pass feeds all pictures into a single NVDEC parser/decoder but only maps selected surfaces, using events to order CUDA copies, blending and NVENC. This is not frame skipping during H.264 decode. Output timestamps are a continuous integer 30 Hz clock. Segmentation does not reset the caption window, re-seek, or reopen hardware. Tested on 8-bit progressive 4:2:0 1080×1920 (coded 1088×1920) and 1280×720; four-byte AVC lengths required. The program rejects discontinuous timestamps, significant rate mismatch, and unsupported reconfiguration rather than guessing a repair.

`--xml` is plain text. The GUI and `streamcap-cli render` support `chat` and `chat_image` via SCR1. The optional `chat_fx` uses SCR2 for timed GIF, WebP and APNG stickers, a 0.6 s static sticker bounce and up to two animated gift cards. Use auto/native with the matching NV30 helper. The other styles retain their original fallback; motion exports reject unsupported engines rather than silently dropping events. The host enforces the existing asset policy. The temporary binary contains pixels, not asset locations. Each clip is capped at 120 frames / four seconds, 1024 px source sides and 256 px scaled width; a frame is held after four seconds. No proprietary full-screen effects are replayed. `*_gift.xml` takes precedence; if no events match, `*_all.xml` is recovered in staging. Only standard gifts use sender and combo fields. Playback and sort notifications are ignored.
