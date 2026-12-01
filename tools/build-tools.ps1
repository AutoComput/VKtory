# build-tools.ps1: the Windows (MSVC) counterpart of build-dxil-probe.sh, plus glslc.
#
#   1. glslc.exe and the SPIRV-Tools executables (spirv-dis, spirv-as, spirv-opt, spirv-val, ...) from
#      shaderc's CI Windows release (the zip the shaderc README "Downloads" section links to), into
#      $Data\tools\. vkback's build.rs reads GLSLC (default: glslc on PATH).
#   2. dxil-spirv at the commit vkback is tested with, cloned with submodules into $Data\deps\dxil-spirv
#      and built Release with CMake + Ninja + MSVC, static C library (dxil-spirv-c-static), static CRT.
#   3. dxil-probe.exe: greenfield/vkback/tools/probe.cpp, patched for MSVC into $Data\deps\probe-win.cpp
#      (probe.cpp includes <unistd.h>, which MSVC has not), linked statically: no DLL beside it.
#      Installed as $Data\vkback\dxil-probe.exe.
#
# Idempotent: each step is skipped when its output is there (-Force redoes all of them).
# $Data is $env:VKTORY_DATA, else %LOCALAPPDATA%\victory.
# Needs: git, Visual Studio 2022 (or Build Tools) with the C++ workload (its cl, CMake and Ninja are used),
# network access for the first run.
[CmdletBinding()]
param(
    [string]$Commit = $(if ($env:DXIL_SPIRV_COMMIT) { $env:DXIL_SPIRV_COMMIT } else { 'b540c8a2484eecc7c2155994c806bbd8a8706f41' }),
    [string]$Data = $(if ($env:VKTORY_DATA) { $env:VKTORY_DATA } else { Join-Path $env:LOCALAPPDATA 'victory' }),
    # A shaderc install.zip URL to use instead of the newest CI build.
    [string]$ShadercUrl = '',
    [int]$Jobs = [Environment]::ProcessorCount,
    [switch]$Force
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 3

$Root = Split-Path -Parent $PSScriptRoot
$Tools = Join-Path $Data 'tools'
$Deps = Join-Path $Data 'deps'
$VkbackDir = Join-Path $Data 'vkback'
$Src = Join-Path $Deps 'dxil-spirv'
$Build = Join-Path $Src 'build-msvc'
New-Item -ItemType Directory -Force $Tools, $Deps, $VkbackDir | Out-Null

function Invoke-Retry([scriptblock]$Block, [int]$Tries = 4) {
    for ($i = 1; ; $i++) {
        try { & $Block; return }
        catch {
            if ($i -ge $Tries) { throw }
            Write-Warning "attempt $i failed: $_ (retrying)"
            Start-Sleep -Seconds (5 * $i)
        }
    }
}

# Runs a native command and throws when it fails.
function Invoke-Native([string]$Exe, [string[]]$ArgList) {
    & $Exe @ArgList
    if ($LASTEXITCODE -ne 0) { throw "$Exe $($ArgList -join ' ') failed (exit $LASTEXITCODE)" }
}

# ---------------------------------------------------------------- 1. glslc + SPIRV-Tools
$Glslc = Join-Path $Tools 'glslc.exe'
if ($Force -or -not (Test-Path $Glslc)) {
    if (-not $ShadercUrl) {
        # The README's badge link (storage.googleapis.com/shaderc/badges/build_link_windows_vs2022_amd64_release.html)
        # has pointed at an install.tgz that does not exist (the artifact is install.zip): list the bucket instead
        # and take the newest build.
        $prefix = 'artifacts/prod/graphics_shader_compiler/shaderc/windows-vs2022-amd64-release/continuous/'
        $items = @(); $token = $null
        do {
            $u = "https://storage.googleapis.com/storage/v1/b/shaderc/o?prefix=$prefix&fields=nextPageToken,items(name)&maxResults=1000"
            if ($token) { $u += "&pageToken=$([uri]::EscapeDataString($token))" }
            $page = $null
            Invoke-Retry { $script:page = Invoke-RestMethod -Uri $u }
            $page = $script:page
            if ($page.PSObject.Properties['items']) { $items += $page.items.name }
            $token = if ($page.PSObject.Properties['nextPageToken']) { $page.nextPageToken } else { $null }
        } while ($token)
        $newest = $items | Where-Object { $_ -match '/continuous/(\d+)/[^/]+/install\.zip$' } |
            Sort-Object { [int]([regex]::Match($_, '/continuous/(\d+)/').Groups[1].Value) } | Select-Object -Last 1
        if (-not $newest) { throw 'no shaderc Windows release build found in the shaderc bucket' }
        $ShadercUrl = "https://storage.googleapis.com/shaderc/$newest"
    }
    # A new, empty directory of its own for the download.
    $dl = Join-Path $Deps ('shaderc-dl-' + [guid]::NewGuid().ToString('N').Substring(0, 8))
    New-Item -ItemType Directory $dl | Out-Null
    $zip = Join-Path $dl 'install.zip'
    Write-Host "downloading $ShadercUrl"
    # curl.exe resumes a cut download (-C -); Invoke-WebRequest does not.
    Invoke-Retry { Invoke-Native 'curl.exe' @('-fSL', '--retry', '5', '-C', '-', '-o', $zip, $ShadercUrl) } 6
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $z = [IO.Compression.ZipFile]::OpenRead($zip)
    try {
        foreach ($e in $z.Entries) {
            if ($e.FullName -match '^install/bin/[^/]+\.exe$') {
                [IO.Compression.ZipFileExtensions]::ExtractToFile($e, (Join-Path $Tools $e.Name), $true)
            }
        }
    } finally { $z.Dispose() }
    Remove-Item -Recurse -Force $dl
}
Invoke-Native $Glslc @('--version')
# The check build.rs makes.
$probeSpv = Join-Path $env:TEMP 'vktory-clamp-check.spv'
Invoke-Native $Glslc @('--target-env=vulkan1.2', '-fshader-stage=compute', (Join-Path $Root 'greenfield\vkback\shaders\clamp.comp'), '-o', $probeSpv)
Remove-Item $probeSpv
Write-Host "glslc: $Glslc (set GLSLC to it, or put $Tools on PATH)"

# ---------------------------------------------------------------- MSVC environment
function Import-VsEnv {
    if (Get-Command cl.exe -ErrorAction SilentlyContinue) { return }
    $vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
    $vs = $null
    if (Test-Path $vswhere) {
        $vs = & $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
    }
    if (-not $vs) { $vs = Get-ChildItem "$env:ProgramFiles\Microsoft Visual Studio\2022\*" -Directory | Select-Object -First 1 -ExpandProperty FullName }
    $vcvars = Join-Path $vs 'VC\Auxiliary\Build\vcvars64.bat'
    if (-not (Test-Path $vcvars)) { throw "vcvars64.bat not found (looked in $vs)" }
    $lines = cmd.exe /c "`"$vcvars`" >nul 2>&1 && set"
    if ($LASTEXITCODE -ne 0) { throw "$vcvars failed" }
    foreach ($l in $lines) { if ($l -match '^([^=]+)=(.*)$') { Set-Item "env:$($Matches[1])" $Matches[2] } }
    # vcvars puts VS's own CMake and Ninja on PATH; make sure of it.
    $cm = Join-Path $vs 'Common7\IDE\CommonExtensions\Microsoft\CMake'
    $env:PATH = "$cm\CMake\bin;$cm\Ninja;$env:PATH"
}

# ---------------------------------------------------------------- 2. dxil-spirv
$Probe = Join-Path $VkbackDir 'dxil-probe.exe'
$StaticLib = Join-Path $Build 'dxil-spirv-c-static.lib'
$needProbe = $Force -or -not (Test-Path $Probe)
if (Test-Path (Join-Path $Src '.git')) {
    $head = (git -C $Src rev-parse HEAD).Trim()
    if ($head -ne $Commit) { $needProbe = $true }
} else { $needProbe = $true }

if ($needProbe) {
    if (-not (Test-Path (Join-Path $Src '.git'))) {
        if (Test-Path $Src) { Remove-Item -Recurse -Force $Src }
        Invoke-Retry { Invoke-Native 'git' @('clone', 'https://github.com/HansKristian-Work/dxil-spirv.git', $Src) }
    }
    $head = (git -C $Src rev-parse HEAD).Trim()
    if ($head -ne $Commit) {
        git -C $Src cat-file -e "$Commit^{commit}" 2>$null
        if ($LASTEXITCODE -ne 0) { Invoke-Retry { Invoke-Native 'git' @('-C', $Src, 'fetch', '--quiet', 'origin') } }
        Invoke-Native 'git' @('-C', $Src, 'checkout', '--quiet', $Commit)
    }
    Invoke-Retry { Invoke-Native 'git' @('-C', $Src, 'submodule', 'update', '--init', '--recursive') }

    Import-VsEnv
    # Static CRT (/MT) everywhere, so dxil-probe.exe needs no DLL at all. CMP0091 lets
    # CMAKE_MSVC_RUNTIME_LIBRARY apply although dxil-spirv asks for CMake 3.10.
    Invoke-Native 'cmake' @('-S', $Src, '-B', $Build, '-G', 'Ninja', '-DCMAKE_BUILD_TYPE=Release',
        '-DCMAKE_C_COMPILER=cl', '-DCMAKE_CXX_COMPILER=cl',
        '-DCMAKE_POLICY_DEFAULT_CMP0091=NEW', '-DCMAKE_MSVC_RUNTIME_LIBRARY=MultiThreaded',
        '-DDXIL_SPIRV_CLI=OFF')
    Invoke-Native 'cmake' @('--build', $Build, '--target', 'dxil-spirv-c-static', '--parallel', "$Jobs")

    # ------------------------------------------------------------ 3. dxil-probe
    # probe.cpp is written for Linux/g++: its only non-portable line is `#include <unistd.h>` (for
    # _exit, which MSVC declares in <stdlib.h>/<process.h>). The patched copy is made from the repo's
    # file each time, so it follows changes to it.
    $orig = Get-Content -Raw (Join-Path $Root 'greenfield\vkback\tools\probe.cpp')
    $fix = "#ifdef _WIN32`n#include <process.h> // _exit`n#else`n#include <unistd.h>`n#endif"
    if (-not $orig.Contains('#include <unistd.h>')) { Write-Warning 'probe.cpp no longer includes <unistd.h>: compiling it unpatched' }
    $patched = $orig.Replace('#include <unistd.h>', $fix)
    $winSrc = Join-Path $Deps 'probe-win.cpp'
    [IO.File]::WriteAllText($winSrc, $patched)

    # A static library carries no dependencies of its own on MSVC: link every library of the build
    # (the linker takes only the objects it needs).
    $libs = Get-ChildItem $Build -Recurse -Filter *.lib | Select-Object -ExpandProperty FullName
    $obj = Join-Path $Deps 'probe-win-obj'
    New-Item -ItemType Directory -Force $obj | Out-Null
    $tmpExe = Join-Path $obj 'dxil-probe.exe'
    Invoke-Native 'cl.exe' (@('/nologo', '/O2', '/std:c++17', '/EHsc', '/MT', '/W3', "/I$Src", "/Fo$obj\", "/Fe$tmpExe", $winSrc, '/link') + $libs)
    Copy-Item -Force $tmpExe $Probe
}

# usage check: no arguments exits 2; an empty input reports parse_fail as JSON.
& $Probe | Out-Null
Write-Host "dxil-probe with no arguments: exit $LASTEXITCODE (2 expected)"
$empty = Join-Path $env:TEMP 'vktory-empty.dxil'
[IO.File]::WriteAllBytes($empty, [byte[]]@())
& $Probe $empty (Join-Path $env:TEMP 'vktory-empty.spv')
Remove-Item $empty
Write-Host "installed $Probe (dxil-spirv $Commit); set VKB_DXIL_PROBE to it"
