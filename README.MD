<p align="center"><img src="dylr/webui/assets/logo.png" width="112" alt="StreamCap"></p>

# StreamCap

Windows x64 多平台直播錄製與彈幕工具。桌面版和 CLI 共用 Rust 核心，提供三語 WebUI、FLV／XML 錄影、本機轉播、OBS 疊層，以及 NVIDIA GPU 加速的彈幕影片合成。僅錄製本人有權保存的內容，遵守平台規範。

**首次使用**：請看 [使用指南](RUST.md)。目前為預覽版，各平台可用性以實際錄製為準。

## 效能

用 Rust 重寫後，與早期 Python 原型在同一台機器實測（i5-13400、RTX 3070、Windows 11，取多輪中位數）：

| 工作 | Python 原型 | StreamCap (Rust) | 差異 |
|---|---:|---:|---:|
| 重建 50,000 條彈幕 | 2.04 秒 | 0.15 秒 | **快 13 倍** |
| 讀取 100 間房間清單 | 0.62 秒 / 31 MiB | 0.10 秒 / 3.4 MiB | **快 6.5 倍、記憶體 -89%** |
| 24 秒徽章＋表情彈幕合成 | 17.2 秒 | 3.5 秒 | **快 5 倍** |
| 主程式大小 | 139 MB（含 Python 執行環境） | 28 MB 單一執行檔 | **-80%** |

NVIDIA 原生合成引擎（NVDEC 解碼 → CUDA 疊字 → NVENC 編碼，全程不經 CPU 搬畫面），與同為 Rust 的 FFmpeg 路徑相比：

| 工作 | FFmpeg 路徑 | NV30 GPU 引擎 | 差異 |
|---|---:|---:|---:|
| 2 小時 39 分整場直播（7.8 GB，純文字彈幕） | 17 分 43 秒 | 12 分 24 秒 | **-30%** |
| 96 秒 1080×1920 聊天室（徽章＋表情） | 14.3 秒 | 7.9 秒 | **-45%，約 12 倍速** |

- 四路同時錄製時，整個程序峰值提交記憶體約 5 MiB，錄影檔與來源逐位元組一致。
- 純文字合成時 RTX 3070 的 NVDEC 使用率約 99%、NVENC 約 92%，已接近硬體上限。
- 數據來自本機合成樣本與實際錄影，耗時會受系統負載影響；不同硬體與直播內容結果會不同。

```powershell
# 需 Rust stable MSVC、Windows SDK、PowerShell 7
pwsh -File .\rust-dev.ps1 test --locked
# 先將 ffmpeg.exe、ffprobe.exe 放在 third_party\ffmpeg\
pwsh -File .\tools\build-rust.ps1 -Smoke
```

新包在 `build/rust/StreamCap-<時間>/`，雙擊 `StreamCap.exe` 或執行 `streamcap-cli.exe --help`。不會自動覆寫現用的 `dist`。

- `src/`：設定、平台、即時錄製、彈幕、轉播、影片合成及桌面／命令列入口。
- `dylr/`：編譯時嵌入的前端、圖示、字型、JS SDK 和 OBS 範本。
- `experiments/nv/`：NVIDIA NVDEC／CUDA／NVENC 原生合成引擎（`StreamCap-NV30.exe`）。
- [使用指南](RUST.md) · [常見問題](FAQ.md) · [驗收清單](RELEASE_CHECKLIST.md)

由 [a5768549](https://github.com/a5768549) 開發維護，以 [MIT License](LICENSE) 開源。FFmpeg、字型、SDK 等第三方元件各自遵循其授權；另行散布前請確認第三方授權及來源要求。

## 致謝

感謝 [LyzenX/DouyinLiveRecorder](https://github.com/LyzenX/DouyinLiveRecorder) 帶來的啟發。StreamCap 以 Rust 從頭打造錄製、彈幕、轉播、GPU 合成與桌面介面，並以開源方式回饋社群。

也感謝這些專案提供的協議研究與工具：

- [douyin-live](https://github.com/YunzhiYike/douyin-live)：抖音彈幕協議
- [X-Bogus](https://github.com/B1gM8c/X-Bogus)：簽名參數研究
- [@hua0512](https://github.com/hua0512)：整理 `dylr/util/webmssdk.js`
- [FFmpeg](https://ffmpeg.org/)：影音處理

歡迎提交 Issue 和 Pull Request。
