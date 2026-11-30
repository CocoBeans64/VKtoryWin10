# build.ps1 [-Out <bin dir>]: builds everything a run needs on Windows and copies it into one folder
# (default VKTORY_BIN from vktory-win.ps1). The Windows counterpart of tools/build.sh
# (docs/win10/PHASE1.md WP1):
#   victory.exe        the PE side (loader, HLE), profile diag, feature diagnostics, built natively
#   vkback_unix.dll    vkback + umem in process (greenfield/wine/vkback-unix, the same crate as the
#                      Wine unix library)
#   vk-store.exe       the shader store tool
#   translate-dir.exe  the shader translator CLI (console ISA -> DXIL)
#   rect-gs.exe        the rectangle-list geometry stage helper
# dxil-probe.exe (DXIL -> SPIR-V through dxil-spirv) is built once with tools/win/build-dxil-probe.ps1.
#
# Needs: the pinned Rust toolchain (rust-toolchain.toml), Visual Studio 2022 with the C++ workload
# (the MSVC linker), the Vulkan SDK (glslc).
param([string]$Out)
. (Join-Path $PSScriptRoot 'lib.ps1')
$R = $script:VktoryRoot
if (-not $Out) { $Out = $env:VKTORY_BIN }
$Log = Join-Path $Out 'build-logs'
New-Item -ItemType Directory -Force $Out, $Log | Out-Null

function Invoke-Step([string]$Name, [string]$Dir, [string[]]$CargoArgs) {
    Write-Host "build: $Name"
    $file = Join-Path $Log "$Name.log"
    Push-Location $Dir
    try {
        # Through cmd: Windows PowerShell turns a native command's stderr (cargo's progress and
        # warnings) into errors once it is redirected.
        $line = "cargo $($CargoArgs -join ' ') -j $env:VKTORY_JOBS > `"$file`" 2>&1"
        Invoke-Heavy $Name { cmd /c $line }
        if ($LASTEXITCODE -ne 0) {
            Get-Content $file -Tail 30 | Write-Host
            throw "build: $Name failed (log: $file)"
        }
    } finally { Pop-Location }
}

Invoke-Step pe $R @('build', '--profile', 'diag', '-p', 'victory', '--features', 'diagnostics')
Invoke-Step dll (Join-Path $R 'greenfield\wine') @('build', '--release', '-p', 'vkback-unix')
Invoke-Step vk-store (Join-Path $R 'greenfield\vkback') @('build', '--release', '--bin', 'vk-store')
Invoke-Step translate (Join-Path $R 'greenfield\vkback\translate') @('build', '--release', '--bins')

Copy-Item -Force @(
    (Join-Path $R 'target\diag\victory.exe'),
    (Join-Path $R 'greenfield\wine\target\release\vkback_unix.dll'),
    (Join-Path $R 'greenfield\target\release\vk-store.exe'),
    (Join-Path $R 'greenfield\vkback\translate\target\release\translate-dir.exe'),
    (Join-Path $R 'greenfield\vkback\translate\target\release\rect-gs.exe')
) $Out
$commit = git -C $R log --oneline -1 2>$null
if (-not $commit) { $commit = 'unknown' }
Set-Content -Encoding utf8 (Join-Path $Out 'commit.txt') $commit
Write-Host "built into $Out ($commit)"
