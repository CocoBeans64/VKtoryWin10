# build-dxil-probe.ps1: builds dxil-probe.exe (greenfield/vkback/tools/probe.cpp), the DXIL -> SPIR-V
# step of the shader pipeline, against dxil-spirv at the commit vkback is tested with, and installs
# it at $VKTORY_DATA\vkback\dxil-probe.exe (override at run time: VKB_DXIL_PROBE). The Windows
# counterpart of tools/build-dxil-probe.sh.
#
# Needs: git, CMake (3.20+), Visual Studio 2022 with the C++ workload, network access for the first clone.
. (Join-Path $PSScriptRoot 'lib.ps1')
# The dxil-spirv commit vkback's translations are tested with (the same pin as build-dxil-probe.sh).
$commit = if ($env:DXIL_SPIRV_COMMIT) { $env:DXIL_SPIRV_COMMIT } else { 'b540c8a2484eecc7c2155994c806bbd8a8706f41' }
$deps = Join-Path $env:VKTORY_DATA 'deps'
$src = Join-Path $deps 'dxil-spirv'
$build = Join-Path $src 'build-msvc'
$outDir = Join-Path $env:VKTORY_DATA 'vkback'
New-Item -ItemType Directory -Force $deps, $outDir | Out-Null

if (-not (Test-Path (Join-Path $src '.git'))) {
    git clone https://github.com/HansKristian-Work/dxil-spirv.git $src
    if ($LASTEXITCODE -ne 0) { throw 'git clone of dxil-spirv failed' }
}
git -C $src fetch --quiet origin 2>$null
git -C $src checkout --quiet $commit
if ($LASTEXITCODE -ne 0) { throw "dxil-spirv: no commit $commit" }
git -C $src submodule update --init --recursive
if ($LASTEXITCODE -ne 0) { throw 'dxil-spirv: submodules failed' }

$cmake = (Get-Command cmake -ErrorAction SilentlyContinue).Source
if (-not $cmake) {
    # Visual Studio's "C++ CMake tools" component is not put on PATH.
    $vsCmake = Join-Path (Get-VsInstall) 'Common7\IDE\CommonExtensions\Microsoft\CMake\CMake\bin\cmake.exe'
    if (Test-Path $vsCmake) { $cmake = $vsCmake }
}
if (-not $cmake) { throw 'no cmake on PATH nor in Visual Studio (CMake 3.20+, or the "C++ CMake tools" component)' }
Invoke-Heavy dxil-spirv {
    & $cmake -S $src -B $build -G 'Visual Studio 17 2022' -A x64
    if ($LASTEXITCODE -ne 0) { throw 'dxil-spirv: cmake configure failed' }
    & $cmake --build $build --config Release --parallel $env:VKTORY_JOBS
    if ($LASTEXITCODE -ne 0) { throw 'dxil-spirv: build failed' }
}

# probe.cpp against the shared library, with cl.exe from the Visual Studio environment.
$lib = Get-ChildItem $build -Recurse -Filter 'dxil-spirv-c-shared.lib' | Select-Object -First 1
$dll = Get-ChildItem $build -Recurse -Filter 'dxil-spirv-c-shared.dll' | Select-Object -First 1
if (-not $lib -or -not $dll) { throw "dxil-spirv: no dxil-spirv-c-shared.lib/.dll under $build" }
$vcvars = Join-Path (Get-VsInstall) 'VC\Auxiliary\Build\vcvars64.bat'
$probe = Join-Path $script:VktoryRoot 'greenfield\vkback\tools\probe.cpp'
$exe = Join-Path $outDir 'dxil-probe.exe'
$obj = Join-Path $build 'probe.obj'
# vcvars64.bat looks for vswhere on PATH.
$env:Path = (Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer') + ';' + $env:Path
$cl = "cl /nologo /O2 /EHsc /std:c++17 /I`"$src`" `"$probe`" /Fo`"$obj`" /Fe`"$exe`" /link `"$($lib.FullName)`""
cmd /c "`"$vcvars`" >nul && $cl"
if ($LASTEXITCODE -ne 0) { throw 'dxil-probe: cl failed' }
Copy-Item -Force $dll.FullName $outDir
Write-Host "installed $exe (dxil-spirv $commit)"
