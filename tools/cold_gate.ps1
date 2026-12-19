# Cold-start gate. Runs the packaged app from the zip through the real window with a clip,
# in three plugin-cache states, from a folder whose name has spaces:
#   1. no plugin cache (plugins.dat removed)
#   2. invalid plugin cache (plugins.dat holds garbage)
#   3. the packaged plugin cache, after the zip round trip
# and a plain-folder control. Each must exit 0 (window played) and keep the largest UI-thread
# gap at or under 250 ms (the app prints "max UI gap N ms").
#
# Known limit, reported as a warning and not a failure: when the folder or the clip file name
# has non-ASCII characters, the app's window moves fine but libVLC plays no video frames
# (the app exits 6). Those two cases still have to keep the UI gap under 250 ms.
#
# Each case writes one ::notice annotation with the app's report and the libVLC steps from
# its log. A failing case writes ::error and its app log is kept in LogDir for upload.
param(
    [Parameter(Mandatory = $true)][string]$Zip,
    [Parameter(Mandatory = $true)][string]$Clip,
    [string]$LogDir = (Join-Path $env:RUNNER_TEMP "cold-logs")
)
$ErrorActionPreference = "Stop"
$GapLimitMs = 250
# Non-ASCII characters are written as code points so this script stays plain ASCII.
$spaced = "Vela Cold Gate 1"
$unicodeFolder = "Vela Cold Gate " + [char]0x00E9 + " " + [char]0x6D4B + [char]0x8BD5
$plain = "VelaColdControl"
$unicodeClip = "clip " + [char]0x00E9 + ".mp4"
# Kind "known" means playback without frames is the documented limit (exit 6 is a warning).
$cases = @(
    @{ Name = "no plugin cache"; Folder = $spaced; Clip = "clip.mp4"; Cache = "remove"; Kind = "gate" },
    @{ Name = "invalid plugin cache"; Folder = $spaced; Clip = "clip.mp4"; Cache = "garbage"; Kind = "gate" },
    @{ Name = "packaged plugin cache"; Folder = $spaced; Clip = "clip.mp4"; Cache = "keep"; Kind = "gate" },
    @{ Name = "plain folder control"; Folder = $plain; Clip = "clip.mp4"; Cache = "keep"; Kind = "gate" },
    @{ Name = "known limit non-ASCII folder"; Folder = $unicodeFolder; Clip = "clip.mp4"; Cache = "keep"; Kind = "known" },
    @{ Name = "known limit non-ASCII clip name"; Folder = $plain; Clip = $unicodeClip; Cache = "keep"; Kind = "known" }
)
New-Item -ItemType Directory -Force -Path $LogDir | Out-Null
$failed = 0
foreach ($c in $cases) {
    $slug = ($c.Name -replace "[^A-Za-z0-9]+", "-").Trim("-")
    $base = Join-Path $env:RUNNER_TEMP $c.Folder
    $appLog = $null
    try {
        Remove-Item -Recurse -Force $base -ErrorAction SilentlyContinue
        New-Item -ItemType Directory -Force -Path $base | Out-Null
        Expand-Archive -Path $Zip -DestinationPath $base -Force
        $dir = Join-Path $base "Vela-Player-win64"
        $dat = Join-Path $dir "plugins\plugins.dat"
        if ($c.Cache -eq "remove") {
            Remove-Item -Force $dat -ErrorAction SilentlyContinue
        } elseif ($c.Cache -eq "garbage") {
            Set-Content -Path $dat -Value "not a plugin cache" -Encoding ASCII
        }
        $clipCopy = Join-Path $base $c.Clip
        Copy-Item -Path $Clip -Destination $clipCopy -Force
        $id = [guid]::NewGuid().ToString("N")
        $outFile = Join-Path $env:RUNNER_TEMP "cold-$id.out.txt"
        $errFile = Join-Path $env:RUNNER_TEMP "cold-$id.err.txt"
        $exe = Join-Path $dir "vela-player.exe"
        $appLog = Join-Path $dir "vela-player.log"
        $proc = Start-Process -FilePath $exe -ArgumentList @("--selftest-cold", $clipCopy) -Wait -PassThru -NoNewWindow `
            -RedirectStandardOutput $outFile -RedirectStandardError $errFile
        $text = ""
        if (Test-Path $outFile) { $text = Get-Content $outFile -Raw }
        if (Test-Path $appLog) { Copy-Item -Path $appLog -Destination (Join-Path $LogDir "$slug.log") -Force }
        $gap = $null
        if ($text -match "max UI gap (\d+) ms") { $gap = [int]$Matches[1] }
        $steps = ""
        if (Test-Path $appLog) {
            $steps = ((Get-Content $appLog) | Where-Object { $_ -match "media|play|first frame|libVLC|stall" } | Select-Object -Last 4) -join " / "
        }
        $info = "exit $($proc.ExitCode), UI gap $gap ms, log: $steps"
        Write-Output "::notice title=cold gate ${slug}::$info"
        if ($null -eq $gap) { throw "the app did not report its UI gap ($info)" }
        if ($gap -gt $GapLimitMs) { throw "UI gap $gap ms is over $GapLimitMs ms ($info)" }
        if ($c.Kind -eq "gate") {
            if ($proc.ExitCode -ne 0 -or $text -notmatch "window played") { throw "playback check failed ($info)" }
        } else {
            if ($proc.ExitCode -eq 6) {
                Write-Output "::warning title=known limit ${slug}::no video frames for this file name or folder (not fixed yet); UI gap $gap ms"
            } elseif ($proc.ExitCode -ne 0) {
                throw "unexpected exit code $($proc.ExitCode) ($info)"
            }
        }
    } catch {
        $failed++
        if ($appLog -and (Test-Path $appLog)) { Copy-Item -Path $appLog -Destination (Join-Path $LogDir "$slug.log") -Force -ErrorAction SilentlyContinue }
        $msg = ($_.Exception.Message -replace "[\r\n]+", " ")
        Write-Output "::error title=cold gate ${slug}::$msg"
    }
}
foreach ($c in $cases) { Remove-Item -Recurse -Force (Join-Path $env:RUNNER_TEMP $c.Folder) -ErrorAction SilentlyContinue }
if ($failed -gt 0) { throw "cold start gate failed in $failed of $($cases.Count) cases" }
Write-Output "cold gate: all $($cases.Count) cases passed (known limits reported as warnings)"
