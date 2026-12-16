# Run with: ./rust-dev.ps1 test --locked  (or any other cargo arguments)
$ErrorActionPreference = 'Stop'
$dev = Join-Path $env:LOCALAPPDATA 'StreamCapDev'
if (!(Get-Command cargo -ErrorAction SilentlyContinue) -and (Test-Path "$dev\cargo\bin\cargo.exe")) {
    $env:CARGO_HOME = "$dev\cargo"
    $env:RUSTUP_HOME = "$dev\rustup"
    $env:Path = "$env:CARGO_HOME\bin;$env:Path"
}
if (!$env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR = "$dev\target" }
if (!$env:CARGO_BUILD_JOBS) { $env:CARGO_BUILD_JOBS = '3' }
$proc = Get-Process -Id $PID
$proc.PriorityClass = 'Idle'
if ([Environment]::ProcessorCount -gt 8) { $proc.ProcessorAffinity = 255 }
Push-Location $PSScriptRoot
try {
    & cargo @args
    $result = $LASTEXITCODE
} finally { Pop-Location }
exit $result
