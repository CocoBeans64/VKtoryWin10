# Dot-sourced by the scripts in tools/win/: loads the configuration and defines small helpers
# (the Windows counterpart of tools/lib.sh).
$ErrorActionPreference = 'Stop'
$script:VktoryRoot = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
$config = if ($env:VKTORY_CONFIG) { $env:VKTORY_CONFIG } else { Join-Path $script:VktoryRoot 'vktory-win.ps1' }
if (-not (Test-Path $config)) {
    throw "no configuration at ${config}: copy tools\win\vktory-win.example.ps1 there and set your paths"
}
. $config

# glslc (shaderc) for vkback's helper shaders: the Vulkan SDK's.
if (-not $env:VULKAN_SDK) {
    # A shell opened before the SDK was installed does not have it yet: the machine's value.
    $env:VULKAN_SDK = [Environment]::GetEnvironmentVariable('VULKAN_SDK', 'Machine')
}
if (-not $env:GLSLC) {
    if (-not $env:VULKAN_SDK) { throw 'VULKAN_SDK is not set: install the Vulkan SDK (it brings glslc), or set GLSLC' }
    $env:GLSLC = Join-Path $env:VULKAN_SDK 'Bin\glslc.exe'
}

# Invoke-Heavy <label> <scriptblock>: a CPU-heavy job at below-normal priority.
function Invoke-Heavy([string]$Label, [scriptblock]$Job) {
    $self = Get-Process -Id $PID
    $was = $self.PriorityClass
    $self.PriorityClass = 'BelowNormal'
    try { & $Job } finally { $self.PriorityClass = $was }
}

# Assert-Present <path> <what>: fail loudly when a required file is missing.
function Assert-Present([string]$Path, [string]$What) {
    if (-not (Test-Path $Path)) { throw "missing ${What}: $Path" }
}

# The Visual Studio C++ environment (cl.exe, link.exe) for a native build step.
function Get-VsInstall {
    $vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
    Assert-Present $vswhere 'vswhere (Visual Studio 2022 with the C++ workload)'
    $path = & $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
    if (-not $path) { throw 'no Visual Studio with the C++ x64 tools' }
    $path
}
