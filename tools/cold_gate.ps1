# Cold-start gate. Runs the packaged app from a folder whose name has spaces and non-ASCII
# characters, through the real window with a clip, in three plugin-cache states:
#   1. no plugin cache (plugins.dat removed)
#   2. invalid plugin cache (plugins.dat holds garbage)
#   3. the packaged plugin cache, after the zip round trip
# The app exits 7 when its largest UI-thread gap is over 250 ms, and run_gui_exe.ps1 fails on that.
# The app's settings and logs are written next to the exe or in the test folder, so each case
# starts from a fresh extraction; the Windows profile folder itself is not replaced.
param(
    [Parameter(Mandatory = $true)][string]$Zip,
    [Parameter(Mandatory = $true)][string]$Clip
)
$ErrorActionPreference = "Stop"
$runner = Join-Path $PSScriptRoot "run_gui_exe.ps1"
# Non-ASCII characters are written as code points so this script stays plain ASCII.
$folder = "Vela Cold Gate " + [char]0x00E9 + " " + [char]0x6D4B + [char]0x8BD5
$base = Join-Path $env:RUNNER_TEMP $folder
$cases = @("no plugin cache", "invalid plugin cache", "packaged plugin cache")
foreach ($case in $cases) {
    Remove-Item -Recurse -Force $base -ErrorAction SilentlyContinue
    New-Item -ItemType Directory -Force -Path $base | Out-Null
    Expand-Archive -Path $Zip -DestinationPath $base -Force
    $dir = Join-Path $base "Vela-Player-win64"
    $dat = Join-Path $dir "plugins\plugins.dat"
    if ($case -eq "no plugin cache") {
        Remove-Item -Force $dat -ErrorAction SilentlyContinue
    } elseif ($case -eq "invalid plugin cache") {
        Set-Content -Path $dat -Value "not a plugin cache" -Encoding ASCII
    }
    $clipCopy = Join-Path $base ("clip " + [char]0x00E9 + ".mp4")
    Copy-Item -Path $Clip -Destination $clipCopy -Force
    Write-Output "cold gate: $case"
    & $runner -Exe (Join-Path $dir "vela-player.exe") -Arguments @("--selftest-cold", $clipCopy) -Expect "window played"
}
Remove-Item -Recurse -Force $base -ErrorAction SilentlyContinue
Write-Output "cold gate: all three cases passed"
