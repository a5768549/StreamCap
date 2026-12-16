# StreamCap 使用指南（Windows x64 預覽）

## 使用

- `StreamCap.exe` 開啟桌面視窗；若本機缺少或無法初始化 WebView2 Runtime，會自動回退為僅綁定 `127.0.0.1`、帶隨機存取權杖的本機瀏覽器介面（亦可用 `streamcap-cli.exe web` 直接啟動）。`streamcap-cli.exe` 是同一套後端的終端機入口。需要 Windows 10/11、Visual C++ 2015–2022 x64 Runtime（桌面視窗建議安裝 Microsoft Edge WebView2 Runtime）。錄製本身直接寫入 FLV，合成影片需要 FFmpeg 與 FFprobe（含 libass 與 libx264）。
- 首次在可寫入的目錄執行時建立 `config.txt`、空白 `rooms.json` 和 `logs/`。預設不開任何轉播服務；每次只允許一個 Rust 寫入程序使用同一資料目錄。相對路徑以 `--root`（預設執行檔所在目錄）為準，不受捷徑工作目錄影響。
- **升級前先結束錄製與轉檔，備份設定與錄影。** 可先用 `streamcap-cli.exe --root "原資料目錄" check` 唯讀驗證，再將 `config.txt`、`rooms.json` 複製到新程式旁。若 `download_dir` 為相對路徑，請改成原錄影資料夾的絕對路徑或另外搬移資料。不要讓兩個實例同時寫入同一目錄。設定內的直播名單、目錄和網路位址不應隨安裝包公開。
- 抖音支援房號、直播間連結、短連結及用戶頁；快手及 B 站支援直播間網址或選定平台後輸入 ID。新增抖音房間可選是否錄製彈幕。房間列的訊息按鈕可切換，下一份錄影生效；不支援的平台不顯示。重要房間獨立排程。斷線與畫質升級一律新建檔案，不把第二個 FLV 標頭寫進舊檔。
- 直播結束或關閉時會收尾 XML。原始檔為 `download/<主播>/<時間>.flv`，伴隨 `.xml`、`_gift.xml`、`_all.xml`。原始封存可能含觀眾訊息，應妥善保管。渲染目錄為 `processing/<主播>/<含副檔名的影片名稱>/`，成品在 `output/<主播>/<含副檔名的影片名稱>/<時間>_danmu.mp4`。支援 `chat_plain`、`chat`、`chat_image`、`marquee`；按 90 秒分段並驗證音畫時間軸。未加 `--force` 時，僅重用有相符 Rust checkpoint 且通過檢查的分段，不信任未知舊分段；既有最終成品不會被 CLI 覆蓋。桌面重新生成會在合成成功後替換成品。轉檔管線以事件驅動等待子程序與任務收尾、行程內快取已驗證編碼器（Windows 具 NVIDIA 驅動時優先直連 `h264_nvenc` 並於硬體失敗時自動依序退回 `libx264`）、來源已為 `yuv420p` 時省略冗餘像素轉換、合併前於段檔未異動時複用已驗證時長並採遞增尾端視窗讀取 FLV 時間戳，兼顧速度與完整幀數驗證。
- 本機轉播預設埠 8090，`/live.flv?room=<編碼後的房間 ID>`，不指定取第一個可用來源。OBS 疊層預設 `http://127.0.0.1:8091/overlay`，訊息 SSE 在 `/danmu`。綁定 `0.0.0.0` 會開放區網讀取，沒有登入驗證；只給自己用請綁 `127.0.0.1`。單一轉播服務最多 32 個播放器，最多快取 16 個房間，慢讀者會斷開。未啟用本機轉播時，每路錄影僅保留 FLV 標頭與編解碼設定（不保留 8 MiB 媒體歷史環），動態開啟轉播後等待下一個關鍵幀即可無縫起播，關閉轉播即釋放媒體緩衝；錄影寫入採 64 KiB 緩衝並在收尾時完整沖刷。
- 微信視頻號轉播預設關閉。啟用後支援三種合法來源：1) 本機將自有 FLV 以 HTTP PUT 送到 `http://127.0.0.1:8092/ingest.flv`；2) 在 `config.txt` 設定 `wechat_relay_source` 為使用者明確授權的公開 HTTPS 串流、本機 loopback HTTP 串流或本機 `.flv` 檔案的絕對路徑（每個播放器獨立從頭串流到檔尾；不攜帶帳密憑證、不跟隨重新導向、狀態回傳不洩漏查詢參數）；3) 未設定時僅自動辨識本機近期統計檔中符合允許清單的公開無簽名 HTTPS FLV，**不沿用帶驗證參數的播放連結**。播放位址為 `http://127.0.0.1:8092/live.flv`。切換來源或檔案後播放器可能需要重連。
- 生命週期與自動轉檔由 Rust 原生實作，不執行任何下載腳本：可在 `config.txt` 啟用 `auto_render_danmu = true`（搭配 `auto_render_mode`）於錄影結束後自動排程合成彈幕影片；亦可在 `config.txt` 顯式設定 `lifecycle_log`（JSONL 事件檔）、`lifecycle_webhook`（限本機 loopback HTTP）或 `lifecycle_command`（限本機既有執行檔，僅透過 `STREAMCAP_*` 環境變數傳遞事件，不經 shell），涵蓋 `open`、`loaded`、`live_start`、`live_end`、`error`、`close`。

## 命令列

```powershell
.\streamcap-cli.exe --help
.\streamcap-cli.exe init
.\streamcap-cli.exe check
.\streamcap-cli.exe rooms
.\streamcap-cli.exe add 123456 --platform douyin --name 範例 --disabled
.\streamcap-cli.exe web
.\streamcap-cli.exe monitor
.\streamcap-cli.exe list
.\streamcap-cli.exe render '.\download\範例\20261210_180000.flv' --mode chat_plain --offline-assets
.\streamcap-cli.exe rebuild '.\download\範例\20261210_180000_all.xml' '.\rebuilt.xml'
.\streamcap-cli.exe merge --input-dir '.\clips' --pattern '*.mp4' --output '.\merged.mp4'
```

`check` 不連網，只檢查設定及工具位置。`rooms`、`list` 為磁碟快照；監控時可按 Ctrl+C 安全結束，啟用 `cli_key_l` 後以 L 顯示當前清單。`web` 直接啟動本機回退瀏覽器介面（可加 `--no-browser` 不自動開啟瀏覽器）。`render` 指定的影片須位於設定的下載目錄內，路徑參數相對命令列目前位置；支援 `--offline-assets`（或環境變數 `STREAMCAP_OFFLINE_ASSETS=1`、`config.txt` 的 `danmu_asset_download = false`）關閉遠端表情／徽章下載，亦支援 `--show-ffmpeg-console`。`rebuild` 預設拒收未正常收尾的封存檔，異常中斷的舊檔可加 `--allow-truncated` 搶救已完成訊息。`merge --room <名稱>` 支援直接合併錄影檔，搭配 `--danmu` 會自動查找隔離輸出目錄中的 `*_danmu.mp4`，亦支援 `--show-ffmpeg-console`。`ffmpeg_path` 可填目錄或 FFmpeg 執行檔；其餘依序查找資料目錄、程式目錄的內附工具與 PATH。

## 片尾與禮物修復（離線、不啟動監控）

```powershell
.\streamcap-cli.exe repair-tail .\clip.flv                  # 只查重複位元組數
.\streamcap-cli.exe repair-tail .\clip.flv .\clean.flv      # 無重編碼；只另存，無符合不建檔
.\streamcap-cli.exe rebuild-gifts .\clip_all.xml .\recovered_gift.xml
```

- 抖音錄影結束時（非手動停止、非畫質切換）在關檔前檢查最後 8 MiB。僅對完整的「影音段、時間戳為零的 onMetaData、相同影音段至 EOF」，確認關鍵幀、兩軌遞增、封包含時間戳逐位元組完全相同，才移除第二段，保留中繼資料。非此結構、時間倒退但內容不同、截斷或偵測失敗均不裁切。已有檔案不自動修改；只對完成錄製的檔案手動執行離線命令，輸出目錄須存在。
- `_gift.xml` 中 `<gift>` 是一般禮物、`<light_gift>` 是輕量通知、`<gift_event kind="play|sort">` 是播放或排序。均以 msg_id 對應原始封存。輕量通知只寫能辨識的 ID、圖示及協議欄位；field_2、field_3、field_10 保留原值，不能當總數，diamond_count 不代表本次收入，不推測匿名送禮者。原始資料仍保存在 `_all.xml`。衝突或解碼失敗計入 invalid，不中斷其後事件。歷史重建不覆寫，僅 `--allow-truncated` 允許搶救未收尾的完整訊息。

## 純文字彈幕加速

`chat_plain` 在 25 或 30 fps 輸出、8 位元 yuv420p / yuvj420p、偶數尺寸且不超過 1920×1080（或直式）時，預設以 Rust 排出字幕切換幀，FFmpeg/libass 用兩個固定亮度底色取得彩色字形和透明度，只在字幕更新時重建圖層。實際合成仍需解碼、混合及編碼，成品不保證位元一致。記憶體峰值可能上升。其他彈幕模式不變。

無訊息、特殊動畫、字幕檔過大或排程超出限制時使用舊 ASS；快取濾鏡失敗或首輪成品驗證未過，也會回到舊路徑。可在啟動前設定 `STREAMCAP_PLAIN_CACHE=0` 強制用舊版，與加速模式的續轉標記不共用。

## 開發與驗證

Windows 開發需要 Rust stable MSVC、Visual Studio Build Tools C++、Windows SDK 與 PowerShell 7。從原始碼目錄執行：

```powershell
pwsh -File .\rust-dev.ps1 test --locked
pwsh -File .\rust-dev.ps1 test --locked --lib ffmpeg_fixture -- --ignored --nocapture
pwsh -File .\rust-dev.ps1 clippy --locked --all-targets
pwsh -File .\rust-dev.ps1 fmt --all -- --check
pwsh -File .\tools\build-rust.ps1 -Smoke
```

`rust-dev.ps1` 使用 PATH 的 Cargo 或本機隔離工具鏈，預設輸出 `%LOCALAPPDATA%\StreamCapDev\target`、低優先序及 3 個建置工作。打包前放置 `third_party/ffmpeg/ffmpeg.exe` 及 `ffprobe.exe`；`-NoMedia` 可省略複製，`-Offline` 要求相依已下載。發行腳本僅輸出到新的 `build/rust/StreamCap-<時間>/`，不覆寫 `dist`，不攜帶帳號、設定、錄影或 Python。`-Smoke` 在另建的空白目錄以隱藏 WebView2 載入實際畫面並驗證 IPC，不開啟監控與轉播。

## 架構

桌面由 Rust + Wry/Tao 驅動內嵌 HTML/CSS/JS，WebView2 不可用時自動回退至本機 loopback 瀏覽器介面。彈幕用 Rust WebSocket、Prost 與內嵌 Boa 執行 JS SDK，不使用外部代簽服務。圖像優先使用內建資源與 MD5 快取（`.cache/badges`、`.cache/emoji`），缺漏的新表情／徽章預設僅從允許清單的公開 HTTPS 來源安全下載並快取（具大小、逾時與解碼限制，可設 `danmu_asset_download = false` 或 `STREAMCAP_OFFLINE_ASSETS=1` 關閉）；寬版文字粉絲團徽章（如 `fansclub_level_v6`）支援依 `fansclub_name` 與 `fansclub_font_color` 在 Windows GDI 合成隊名，未快取時回退內建等級圖示。Windows 轉檔預設以 `CREATE_NO_WINDOW` 隱藏執行；啟用 `show_ffmpeg_console = true` 或 CLI `--show-ffmpeg-console` 時於真實轉檔與合併改用 `CREATE_NEW_CONSOLE`，仍保有進度追蹤、180 秒逾時看門狗與取消即終止。各平台的即時可用性受對方服務、網路和地區影響，離線測試不能取代實播驗收。
