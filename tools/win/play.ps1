# play.ps1 [-Bin <dir>] [-RunSecs N] [-NoAutoPress] [-Extra 'A=1','B=2']: runs the title natively on
# Windows with vkback in process (docs/win10/PHASE1.md), the counterpart of tools/play.sh. Each start
# gets a fresh run folder under VKTORY_RUNS with log.txt (the PE side) and vk.log (vkback).
#
#   -RunSecs N     end the run after N seconds (default: no limit, quit the title to end)
#   -NoAutoPress   do not press Enter (pad A) at start-up; by default it is pressed every 2 s until the
#                  world shows (>= 1000 draws a frame three samples in a row), then you drive
#   -Extra         more switches, NAME=VALUE (each VKB_*/UMEM_*/VICTORY_* switch is documented where it
#                  is read; the list is greenfield/tools/policy/toggles.txt)
#   $env:STORE_WARM = '0' skips the shader store's warm step (tools\win\store-warm.ps1)
#   -Debugger <cdb.exe> [-DebuggerScript <file>]  run victory.exe under cdb (tools/win/lod-lights.dbg)
# F9 in the game window marks a moment: a "vkback mark N" line in vk.log and the frame as <run>\shot-markN.png.
param([string]$Bin, [int]$RunSecs = 0, [switch]$NoAutoPress, [string[]]$Extra = @(), [string]$Debugger = '', [string]$DebuggerScript = '')
. (Join-Path $PSScriptRoot 'lib.ps1')
if (-not $Bin) { $Bin = $env:VKTORY_BIN }
$exe = Join-Path $Bin 'victory.exe'
$dll = Join-Path $Bin 'vkback_unix.dll'
Assert-Present $exe 'victory.exe (tools\win\build.ps1)'
Assert-Present $dll 'vkback_unix.dll (tools\win\build.ps1)'
Assert-Present (Join-Path $Bin 'translate-dir.exe') 'translate-dir.exe (tools\win\build.ps1)'
Assert-Present (Join-Path $Bin 'rect-gs.exe') 'rect-gs.exe (tools\win\build.ps1)'
$title = Join-Path $env:VKTORY_GAME_DIR $env:VKTORY_TITLE_EXE
Assert-Present $title 'the title executable (VKTORY_GAME_DIR, VKTORY_TITLE_EXE)'
if (-not $env:VICTORY_BCPACK_TABLES) { throw 'VICTORY_BCPACK_TABLES is not set (vktory-win.ps1): the title''s compressed textures need it' }
Assert-Present $env:VICTORY_BCPACK_TABLES 'the BCPack tables (VICTORY_BCPACK_TABLES)'
# Agility SDK 1.614.1 (apps/victory/src/main.rs): Windows 10's in-box D3D12 refuses the title's root
# signatures. D3D12Core.dll comes from the user's own Microsoft.Direct3D.D3D12 download (VKTORY_D3D12CORE).
$coreHash = '8A23D826B25B4329522FF451CB52B7F2B34D7F2913CFEB878371CE8BD765FE2D'
$core = Join-Path $Bin 'D3D12\D3D12Core.dll'
if (-not ((Test-Path $core) -and (Get-FileHash $core -Algorithm SHA256).Hash -eq $coreHash)) {
    if (-not ($env:VKTORY_D3D12CORE -and (Test-Path $env:VKTORY_D3D12CORE) -and
            (Get-FileHash $env:VKTORY_D3D12CORE -Algorithm SHA256).Hash -eq $coreHash)) {
        throw 'VKTORY_D3D12CORE (vktory-win.ps1) must name D3D12Core.dll 1.614.1 (Microsoft.Direct3D.D3D12 package, build\native\bin\x64)'
    }
    New-Item -ItemType Directory -Force (Split-Path $core) | Out-Null
    Copy-Item -LiteralPath $env:VKTORY_D3D12CORE -Destination $core -Force
    Write-Host "D3D12Core.dll 1.614.1 copied to $core"
}

$D = Join-Path $env:VKTORY_RUNS (Get-Date -Format 'yyyyMMdd-HHmmss')
New-Item -ItemType Directory -Force $D | Out-Null
$commit = Join-Path $Bin 'commit.txt'
if (Test-Path $commit) { Copy-Item $commit (Join-Path $D 'build.txt') }

& (Join-Path $PSScriptRoot 'store-warm.ps1') -Bin $Bin *> (Join-Path $D 'store-warm.txt')
if ($LASTEXITCODE -ne 0) { Write-Host "store warm failed (see $D\store-warm.txt); the run translates on its own" }

# The switches a run needs. Paths are absolute: the title runs with another working directory.
$env:VICTORY_UMEM_SO = $dll
$env:VKB_TRANSLATE_DIR = Join-Path $Bin 'translate-dir.exe'
if (-not $env:VKB_DXIL_PROBE) { $env:VKB_DXIL_PROBE = Join-Path $env:VKTORY_DATA 'vkback\dxil-probe.exe' }
if (-not $env:VICTORY_SHADER_LOOP_LIMIT) { $env:VICTORY_SHADER_LOOP_LIMIT = '4096' }
$env:VKB_LIVE_DIR = Join-Path $D 'vk'
$env:VKB_LIVE_LOG = Join-Path $D 'vk.log'
$env:VKB_LIVE_SHOT = Join-Path $D 'shot'
$env:VKB_STATS = '1'
# The title's own data (user profile, saves, storage, temp) apart from other VIctory forks' in
# %LOCALAPPDATA%ictory\data: a profile or save another fork wrote may not be what this one expects.
if (-not $env:VICTORY_DATA_DIR) { $env:VICTORY_DATA_DIR = Join-Path $env:VKTORY_DATA 'title-data' }
New-Item -ItemType Directory -Force $env:VICTORY_DATA_DIR | Out-Null
$keys = Join-Path $D 'keys.txt'
New-Item -ItemType File -Force $keys | Out-Null
$env:VICTORY_KEYS_FILE = $keys
# -Extra switches hold for this run only: the shell that ran the script keeps its environment otherwise.
$restore = @{}
foreach ($e in $Extra) {
    $k, $v = $e -split '=', 2
    $restore[$k] = [Environment]::GetEnvironmentVariable($k)
    [Environment]::SetEnvironmentVariable($k, $v)
}
Assert-Present $env:VKB_DXIL_PROBE 'dxil-probe.exe (tools\win\build-dxil-probe.ps1)'

$log = Join-Path $D 'log.txt'
$build = if (Test-Path $commit) { Get-Content $commit } else { '?' }
Write-Host "run folder $D (build $build)"
# Through cmd so stdout and stderr go to one log (as play.sh's 2>&1).
# -Debugger <cdb.exe> [-DebuggerScript <file>]: the same run under cdb (its output goes to log.txt too).
$prefix = ''
if ($Debugger) {
    $prefix = "`"$Debugger`" -g "
    if ($DebuggerScript) { $prefix += "-c `"`$`$<$DebuggerScript`" " }
}
$p = Start-Process -FilePath $env:ComSpec -ArgumentList '/c', "`"$prefix`"$exe`" run `"$title`" --execute > `"$log`" 2>&1`"" -WorkingDirectory $Bin -NoNewWindow -PassThru
$started = Get-Date
$pressing = -not $NoAutoPress
$auto = Join-Path $D 'autopress.txt'
Start-Sleep -Seconds 5
while (-not $p.HasExited) {
    if ($RunSecs -gt 0 -and ((Get-Date) - $started).TotalSeconds -ge $RunSecs) {
        Write-Host "run: $RunSecs s are up, ending the title"
        taskkill /T /F /PID $p.Id | Out-Null
        break
    }
    if ($pressing) {
        Add-Content $keys 'Enter'
        $draws = Select-String -Path $log -Pattern ' ([0-9]+) draws/frame' -AllMatches -ErrorAction SilentlyContinue |
            Select-Object -Last 3 | ForEach-Object { [int]$_.Matches[-1].Groups[1].Value }
        if (@($draws | Where-Object { $_ -ge 1000 }).Count -ge 3) {
            Add-Content $auto "autopress: in the world at $(Get-Date -Format 'HH:mm:ss')"
            $pressing = $false
        }
    }
    Start-Sleep -Seconds 2
}
$p.WaitForExit()
# On a line of its own: a killed run leaves the last log line cut.
Add-Content $log "`nEXIT $($p.ExitCode)"
Write-Host "run ended (exit $($p.ExitCode)); logs in $D"
foreach ($k in $restore.Keys) { [Environment]::SetEnvironmentVariable($k, $restore[$k]) }
