# debug-lod-lights.ps1: the M1 crash investigation run (docs/win10/PHASE1.md): play.ps1 under cdb with
# tools/win/lod-lights-trace.dbg (or -Script another), the diagnostic switches cleared first.
param([string]$Script = (Join-Path $PSScriptRoot 'lod-lights-trace.dbg'), [string]$Cdb = 'G:\tools-dl\cdb\cdb.exe', [int]$RunSecs = 240)
$env:VICTORY_UMEM_COMMITS = $null
$env:VICTORY_UMEM_POOL = $null
& (Join-Path $PSScriptRoot 'play.ps1') -RunSecs $RunSecs -Debugger $Cdb -DebuggerScript $Script
