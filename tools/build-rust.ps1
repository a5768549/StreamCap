#requires -Version 7.0
[CmdletBinding()]
param([switch]$Offline, [switch]$NoMedia, [switch]$Smoke)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$target = if ($env:CARGO_TARGET_DIR) { [IO.Path]::GetFullPath($env:CARGO_TARGET_DIR, $root) } else { Join-Path $env:LOCALAPPDATA 'StreamCapDev\target' }
$flags = @('build', '--release', '--locked', '--bins')
if ($Offline) { $flags += '--offline' }
& pwsh -NoProfile -File "$root\rust-dev.ps1" @flags
if ($LASTEXITCODE) { throw "Cargo failed: $LASTEXITCODE" }
# A fresh output directory also prevents stale DLLs, configuration or live data entering a build.
$dir = Join-Path $root ('build\rust\StreamCap-' + (Get-Date -Format 'yyyyMMdd-HHmmss-fff'))
New-Item -Path $dir -ItemType Directory | Out-Null
foreach ($exe in 'StreamCap.exe','streamcap-cli.exe') {
    Copy-Item -LiteralPath "$target\release\$exe" -Destination $dir
}
foreach ($document in 'LICENSE','RUST.md') { Copy-Item -LiteralPath "$root\$document" -Destination $dir }
if (!$NoMedia) {
    foreach ($exe in 'ffmpeg.exe','ffprobe.exe') {
        Copy-Item -LiteralPath "$root\third_party\ffmpeg\$exe" -Destination $dir
    }
}
if ($Smoke) {
    $sandbox = Join-Path $root ('build\rust-smoke\' + [guid]::NewGuid())
    & "$dir\streamcap-cli.exe" --root $sandbox init
    if ($LASTEXITCODE) { throw 'First launch failed' }
    & "$dir\streamcap-cli.exe" --root $sandbox check
    if ($LASTEXITCODE) { throw 'Settings or tools failed' }
    $oldSmoke = $env:STREAMCAP_UI_SMOKE
    try {
        $env:STREAMCAP_UI_SMOKE = '1'
        $proc = Start-Process -FilePath "$dir\StreamCap.exe" -ArgumentList @('--root', ('"' + $sandbox + '"')) -WorkingDirectory $dir -PassThru -Wait
        if ($proc.ExitCode -ne 0) { throw "WebView2 smoke failed; inspect $sandbox\logs" }
        Write-Host 'WEBVIEW2_SMOKE_PASS'
    } finally { $env:STREAMCAP_UI_SMOKE = $oldSmoke }
}
Get-ChildItem -LiteralPath $dir -File | Get-FileHash -Algorithm SHA256 | ForEach-Object { "$($_.Hash)  $(Split-Path $_.Path -Leaf)" } | Set-Content -LiteralPath "$dir\SHA256SUMS" -Encoding ascii
Write-Output $dir
