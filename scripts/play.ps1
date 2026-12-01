# Builds what is missing and starts the title on vkback, on Windows itself (no Wine).
#   scripts\play.ps1 [-Exe <the title's executable>] [-Secs N] [-NoBuild] [-More @{VKB_X='1'}]
# -Exe      default: game_scarlett_master.exe in the game folder of victory.toml / VICTORY_GAME_DIR
# -Secs     end the run after N seconds (default: until the title is closed)
# -NoBuild  start what the bin folder holds
# -NoPress  do not press Enter (pad A) at the start; by default it is pressed every 2 s until the world
#           shows (1000 draws a frame or more, three samples in a row), then you drive
# -Marks N  press F9 every N seconds once the world shows (a line in vk.log and <run>\shot-markN.png each)
# -GpuProf N  N seconds after the world shows, profile one frame's GPU time by pass and title pipeline
#           (vkback gpuprof.rs: the lines go to vk.log)
# -Console  the console the title sees: series-x (default; it renders 3840x2160) or series-s
# -Window   a framed window with this client size (1920x1080; 1 = 1280x720) in place of borderless full screen
# -Tables   the BCPack tables file (VICTORY_BCPACK_TABLES), when the variable is not set
# -More     other switches (VKB_*, UMEM_*, VICTORY_*; greenfield/tools/policy/toggles.txt lists them)
# Each start gets a run folder under %LOCALAPPDATA%\victory\runs with log.txt (the PE side) and vk.log (vkback).
# Needs: tools\build-tools.ps1 run once (glslc, dxil-probe), the pinned Rust toolchain, Visual Studio's C++ tools.
param(
    [string]$Exe,
    [int]$Secs = 0,
    [switch]$NoBuild,
    [switch]$NoPress,
    [int]$Marks = 0,
    [int]$GpuProf = 0,
    [ValidateSet('series-x', 'series-s')][string]$Console = 'series-x',
    [string]$Window,
    [string]$Tables,
    [hashtable]$More = @{}
)
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$data = if ($env:VKTORY_DATA) { $env:VKTORY_DATA } else { Join-Path $env:LOCALAPPDATA 'victory' }
$bin = Join-Path $data 'bin\current'
$cargo = Join-Path $env:USERPROFILE '.cargo\bin\cargo.exe'
$glslc = Join-Path $data 'tools\glslc.exe'
$probe = Join-Path $data 'vkback\dxil-probe.exe'
foreach ($need in $glslc, $probe) {
    if (-not (Test-Path $need)) { throw "No $need. Run tools\build-tools.ps1 first." }
}

function Step([string]$name, [string]$dir, [string[]]$cargoArgs) {
    Write-Host "build: $name"
    Push-Location $dir
    try {
        & $cargo @cargoArgs
        if ($LASTEXITCODE -ne 0) { throw "build: $name failed" }
    } finally { Pop-Location }
}

if (-not $NoBuild) {
    $env:GLSLC = $glslc
    Step 'victory.exe' $root @('build', '--profile', 'diag', '-p', 'victory', '--features', 'diagnostics')
    Step 'vkback_unix.dll' (Join-Path $root 'greenfield\wine') @('build', '--release', '-p', 'vkback-unix')
    Step 'vk-store' (Join-Path $root 'greenfield') @('build', '--release', '-p', 'vkback', '--bin', 'vk-store')
    Step 'translate-dir, rect-gs' (Join-Path $root 'greenfield\vkback\translate') @('build', '--release', '--bins')
    New-Item -ItemType Directory -Force $bin | Out-Null
    Copy-Item -Force @(
        (Join-Path $root 'target\diag\victory.exe'),
        (Join-Path $root 'greenfield\wine\target\release\vkback_unix.dll'),
        (Join-Path $root 'greenfield\target\release\vk-store.exe'),
        (Join-Path $root 'greenfield\vkback\translate\target\release\translate-dir.exe'),
        (Join-Path $root 'greenfield\vkback\translate\target\release\rect-gs.exe')
    ) $bin
    (git -C $root log --oneline -1) | Set-Content (Join-Path $bin 'commit.txt')
}
foreach ($need in 'victory.exe', 'vkback_unix.dll', 'translate-dir.exe', 'rect-gs.exe') {
    if (-not (Test-Path (Join-Path $bin $need))) { throw "No $need in $bin (run without -NoBuild)." }
}

if (-not $Exe) {
    $game = $env:VICTORY_GAME_DIR
    $toml = Join-Path $root 'victory.toml'
    if (-not $game -and (Test-Path $toml)) {
        $line = Select-String -Path $toml -Pattern "^\s*game_dir\s*=\s*'([^']+)'" | Select-Object -First 1
        if ($line) { $game = $line.Matches[0].Groups[1].Value }
    }
    if (-not $game) { throw 'No -Exe, and no game folder in victory.toml or VICTORY_GAME_DIR.' }
    $Exe = Join-Path $game 'game_scarlett_master.exe'
}
if (-not (Test-Path $Exe)) { throw "No $Exe." }
$Exe = (Resolve-Path $Exe).Path

$run = Join-Path $data ('runs\' + (Get-Date -Format 'yyyyMMdd-HHmmss'))
New-Item -ItemType Directory -Force $run | Out-Null
Copy-Item -ErrorAction SilentlyContinue (Join-Path $bin 'commit.txt') (Join-Path $run 'build.txt')

# The switches a run needs. Paths are absolute: the title runs with another working directory.
$settings = @{
    VICTORY_UMEM_SO           = Join-Path $bin 'vkback_unix.dll'
    VKB_TRANSLATE_DIR         = Join-Path $bin 'translate-dir.exe'
    VKB_DXIL_PROBE            = $probe
    VICTORY_SHADER_LOOP_LIMIT = '4096'
    VKB_LIVE_DIR              = Join-Path $run 'vk'
    VKB_LIVE_LOG              = Join-Path $run 'vk.log'
    VKB_LIVE_SHOT             = Join-Path $run 'shot'
    VKB_STATS                 = '1'
    VICTORY_KEYS_FILE         = Join-Path $run 'keys.txt'
    # The card's waves have 32 lanes (NVIDIA): console wave64 programs take their 32-lane forms.
    VICTORY_HOST_MAX_WAVE     = '32'
    # Its uniform buffers start on 64 bytes, its storage buffers on 16: constant views are storage buffers.
    VKB_CBV_SSBO              = '1'
}
if ($Window) { $settings.VICTORY_WINDOW = $Window }
if ($Tables) { $settings.VICTORY_BCPACK_TABLES = (Resolve-Path $Tables).Path }
foreach ($k in $More.Keys) { $settings[$k] = $More[$k] }
foreach ($k in $settings.Keys) { Set-Item "Env:$k" $settings[$k] }
if (-not $env:VICTORY_BCPACK_TABLES) { Write-Warning 'VICTORY_BCPACK_TABLES is not set: BCPack textures will fail to decode (README.md, "BCPack tables").' }

Set-Content (Join-Path $run 'keys.txt') $null
Write-Host "run folder $run"
$log = Join-Path $run 'log.txt'
Push-Location $root   # victory.toml is looked for here
try {
    $p = Start-Process -FilePath (Join-Path $bin 'victory.exe') -ArgumentList @('run', "`"$Exe`"", '--execute', '--console', $Console) `
        -RedirectStandardOutput $log -RedirectStandardError (Join-Path $run 'err.txt') -NoNewWindow -PassThru
    # The PE side's lines (stderr) say how many draws a frame has: the world shows from 1000 on.
    $err = Join-Path $run 'err.txt'
    $keys = Join-Path $run 'keys.txt'
    $started = Get-Date
    $inWorld = $NoPress.IsPresent
    $worldAt = Get-Date
    $lastMark = Get-Date
    while (-not $p.WaitForExit(2000)) {
        if ($Secs -gt 0 -and ((Get-Date) - $started).TotalSeconds -ge $Secs) { Stop-Process -Id $p.Id -Force; break }
        if (-not $inWorld) {
            Add-Content $keys 'Enter'
            $last = @(Select-String -Path $err -Pattern ' (\d+) draws/frame' -ErrorAction SilentlyContinue | Select-Object -Last 3)
            if ($last.Count -eq 3 -and -not ($last | Where-Object { [int]$_.Matches[0].Groups[1].Value -lt 1000 })) {
                $inWorld = $true
                $worldAt = Get-Date
                Write-Host ("in the world after {0:n0} s" -f ((Get-Date) - $started).TotalSeconds)
                $lastMark = Get-Date
            }
        } elseif ($GpuProf -gt 0 -and ((Get-Date) - $worldAt).TotalSeconds -ge $GpuProf) {
            Set-Content (Join-Path $run 'shot.gpuprof') '1'
            $GpuProf = 0
        } elseif ($Marks -gt 0 -and ((Get-Date) - $lastMark).TotalSeconds -ge $Marks) {
            Add-Content $keys 'F9'
            $lastMark = Get-Date
        }
    }
    $p.WaitForExit()
    Add-Content $log "`nEXIT $($p.ExitCode)"
    Write-Host "exit $($p.ExitCode); logs in $run"
} finally { Pop-Location }
