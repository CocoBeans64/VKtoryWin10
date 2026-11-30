# store-warm.ps1 [-Bin <bin dir>]: the shader store's warm step before a run (vkback shaderstore.rs,
# vk-store), the Windows counterpart of tools/store-warm.sh. Translates every shader the store has
# recorded (VKB_SHADER_STORE, default %LOCALAPPDATA%\victory\shader-store) with this build's translate-dir
# and dxil-probe into the translator key's database, which the run reads directly. Seconds once the key's
# database is filled; minutes for a new translator build. $env:STORE_WARM = '0' skips it.
param([string]$Bin)
. (Join-Path $PSScriptRoot 'lib.ps1')
if (-not $Bin) { $Bin = $env:VKTORY_BIN }
if ($env:STORE_WARM -eq '0') { Write-Host 'store warm skipped (STORE_WARM=0)'; exit 0 }
Assert-Present (Join-Path $Bin 'vk-store.exe') 'vk-store.exe (tools\win\build.ps1)'
Assert-Present (Join-Path $Bin 'translate-dir.exe') 'translate-dir.exe (tools\win\build.ps1)'
$env:VKB_TRANSLATE_DIR = Join-Path $Bin 'translate-dir.exe'
if (-not $env:VKB_DXIL_PROBE) { $env:VKB_DXIL_PROBE = Join-Path $env:VKTORY_DATA 'vkback\dxil-probe.exe' }
Assert-Present $env:VKB_DXIL_PROBE 'dxil-probe.exe (tools\win\build-dxil-probe.ps1)'
if (-not $env:VICTORY_SHADER_LOOP_LIMIT) { $env:VICTORY_SHADER_LOOP_LIMIT = '4096' }
$tmp = Join-Path ([IO.Path]::GetTempPath()) ("vktory-warm-" + [Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Force $tmp | Out-Null
try {
    Invoke-Heavy store-warm { & (Join-Path $Bin 'vk-store.exe') warm (Join-Path $tmp 'vk') }
    exit $LASTEXITCODE
} finally {
    Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue
}
