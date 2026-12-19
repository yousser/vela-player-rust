# Cold-start gate. Runs the packaged app from the zip through the real window with a clip,
# in three plugin-cache states, from a folder whose name has spaces and non-ASCII characters:
#   1. no plugin cache (plugins.dat removed)
#   2. invalid plugin cache (plugins.dat holds garbage)
#   3. the packaged plugin cache, after the zip round trip
# Later cases use a plain ASCII folder and clip name (control), and split the two kinds of
# path (folder or clip name) so a failure can be told apart.
# The app exits 7 when its largest UI-thread gap is over 250 ms. Each case writes one
# ::notice annotation with the app's report and the libVLC steps from its log, so the
# numbers show in the workflow summary even when the step passes. A failing case writes
# ::error and the app's log is kept in LogDir for the failure upload step.
param(
    [Parameter(Mandatory = $true)][string]$Zip,
    [Parameter(Mandatory = $true)][string]$Clip,
    [string]$LogDir = (Join-Path $env:RUNNER_TEMP "cold-logs")
)
$ErrorActionPreference = "Stop"
# Non-ASCII characters are written as code points so this script stays plain ASCII.
$spaced = "Vela Cold Gate " + [char]0x00E9 + " " + [char]0x6D4B + [char]0x8BD5
$plain = "VelaColdControl"
$cases = @(
    @{ Name = "no plugin cache"; Folder = $spaced; Clip = "clip " + [char]0x00E9 + ".mp4"; Cache = "remove" },
    @{ Name = "invalid plugin cache"; Folder = $spaced; Clip = "clip " + [char]0x00E9 + ".mp4"; Cache = "garbage" },
    @{ Name = "packaged plugin cache"; Folder = $spaced; Clip = "clip " + [char]0x00E9 + ".mp4"; Cache = "keep" },
    @{ Name = "control, plain path"; Folder = $plain; Clip = "clip.mp4"; Cache = "keep" },
    @{ Name = "split, spaced non-ASCII folder, plain clip"; Folder = $spaced; Clip = "clip.mp4"; Cache = "keep" },
    @{ Name = "split, plain folder, non-ASCII clip"; Folder = $plain; Clip = "clip " + [char]0x00E9 + ".mp4"; Cache = "keep" }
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
        $report = (($text -split "`n") | Where-Object { $_ -match "window|gap|FAIL|stall|self-test" } | Select-Object -Last 3) -join " / "
        $steps = ""
        if (Test-Path $appLog) {
            $steps = ((Get-Content $appLog) | Where-Object { $_ -match "media|play|first frame|libVLC|stall" } | Select-Object -Last 6) -join " / "
        }
        Write-Output "::notice title=cold gate ($($c.Name))::exit $($proc.ExitCode): $report || log: $steps"
        if ($proc.ExitCode -ne 0) { throw "exit code $($proc.ExitCode): $report || log: $steps" }
        if ($text -notmatch "window played") { throw "the window did not report a played clip" }
    } catch {
        $failed++
        if ($appLog -and (Test-Path $appLog)) { Copy-Item -Path $appLog -Destination (Join-Path $LogDir "$slug.log") -Force -ErrorAction SilentlyContinue }
        $msg = ($_.Exception.Message -replace "[\r\n]+", " ")
        Write-Output "::error title=cold gate ($($c.Name))::$msg"
    }
}
foreach ($c in $cases) { Remove-Item -Recurse -Force (Join-Path $env:RUNNER_TEMP $c.Folder) -ErrorAction SilentlyContinue }
if ($failed -gt 0) { throw "cold start gate failed in $failed of $($cases.Count) cases" }
Write-Output "cold gate: all $($cases.Count) cases passed"
