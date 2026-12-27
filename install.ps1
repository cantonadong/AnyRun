# 构建并安装（也用于更新）。首次运行会自动登记开机自启。
param([string]$Dest = 'D:\Program\AnyRun')
$ErrorActionPreference = 'Stop'
Push-Location $PSScriptRoot
try {
    cargo build --release
    if ($LASTEXITCODE -ne 0) { throw '构建失败' }
    $exe = Join-Path $Dest 'anyrun.exe'
    New-Item -ItemType Directory -Force $Dest | Out-Null
    if (Test-Path $exe) { Start-Process $exe '--quit' -Wait; Start-Sleep -Milliseconds 500 }
    Copy-Item 'target\release\anyrun.exe' $exe -Force
    Start-Process $exe '--background'
    "已安装并启动：$exe"
} finally { Pop-Location }