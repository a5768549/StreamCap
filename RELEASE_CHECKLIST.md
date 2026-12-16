# 發行驗收

## 離線關卡

```powershell
pwsh -File .\rust-dev.ps1 fmt --all -- --check
pwsh -File .\rust-dev.ps1 clippy --locked --all-targets -- -D warnings
pwsh -File .\rust-dev.ps1 test --locked --all-targets -- --include-ignored --test-threads=2
npm test
pwsh -File .\tools\build-rust.ps1 -Smoke
```

包含合成 FLV 測試，請預先放置 `third_party/ffmpeg/ffmpeg.exe` 與 `ffprobe.exe`。檢查 `SHA256SUMS`、CLI 與桌面程式的相依，確認沒有個人設定與錄影。以 `--root` 指向隔離測試目錄驗證首次啟動，`check`、`rooms` 和 `list` 不得啟動監控。

## 發行前手動驗收（不可由離線測試代替）

- 在乾淨 Windows x64 主機確認 WebView2、VC++ Runtime、三種語言、選擇目錄、通知和正常退出。
- 建立獲授權的抖音、快手、B 站房間；驗證錄影、重要標記、開關、下播、抖音彈幕及禮物 XML。實際斷網／恢復後應另建檔案，並以 OBS／VLC 驗證轉播、疊層及慢速客戶端。
- 測試視頻號公開來源及本機推流，核對不會洩漏來源連結。已有查詢簽名的來源不保證能自動轉播。
- 3–5 間持續錄製至少 2 小時，檢查 CPU、記憶體、磁碟和日誌；另測磁碟不足、關機收尾、取消渲染及重啟後續轉。
- 用長片和大量彈幕確認四種樣式、圖示缺失回退、非零開始時間、音畫長度、片段邊界與結尾。重新檢查依賴公告、發行授權及 Windows Defender 結果。正式切換須先備份，確認原程式已閒置並取得同意。
