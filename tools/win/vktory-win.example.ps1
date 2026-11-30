# VKtory run configuration for Windows (PowerShell, dot-sourced by the scripts in tools/win/).
# Copy to `vktory-win.ps1` in the repository root (git-ignored) or point $env:VKTORY_CONFIG at
# your copy, then set every path to YOUR files. Nothing from the title ships with VKtory.
# Every value can also be set in the environment; the environment wins.

function Set-VktoryDefault([string]$Name, [string]$Value) {
    if (-not [Environment]::GetEnvironmentVariable($Name)) { [Environment]::SetEnvironmentVariable($Name, $Value) }
}

# Your own, legally obtained dump of the title (read-only is fine).
Set-VktoryDefault VKTORY_GAME_DIR 'D:\path\to\your\title-dump'

# The title's executable, relative to VKTORY_GAME_DIR.
Set-VktoryDefault VKTORY_TITLE_EXE '<title>.exe'

# Where VKtory keeps its own data: builds, the shader store, dxil-probe, dxil-spirv's sources.
Set-VktoryDefault VKTORY_DATA (Join-Path $env:LOCALAPPDATA 'vktory')

# One folder per run (log.txt, vk.log, screenshots) goes under this one.
Set-VktoryDefault VKTORY_RUNS (Join-Path $env:VKTORY_DATA 'runs')

# Build folder (tools/win/build.ps1 writes victory.exe, vkback_unix.dll, vk-store.exe,
# translate-dir.exe, rect-gs.exe here).
Set-VktoryDefault VKTORY_BIN (Join-Path $env:VKTORY_DATA 'bin\current')

# The BCPack format's constant tables (a file you have; not in the repository: README "BCPack tables",
# layout at victory-formats bcpack.rs `Tables::parse`). Without it the title's compressed textures fail.
Set-VktoryDefault VICTORY_BCPACK_TABLES 'D:\path\to\bcpack-tables.bin'
# D3D12Core.dll 1.614.1 from the Microsoft.Direct3D.D3D12 NuGet package (build\native\bin\x64): play.ps1 puts it in <bin>\D3D12\
Set-VktoryDefault VKTORY_D3D12CORE 'D:\path\to\D3D12Core.dll'

# Parallel jobs for builds and whole-store shader translation. Leave cores free while you measure.
Set-VktoryDefault VKTORY_JOBS '6'
