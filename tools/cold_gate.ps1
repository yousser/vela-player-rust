# Cold-start gate. Runs the packaged app from a folder whose name has spaces and non-ASCII
# characters, through the real window with a clip, in three plugin-cache states:
#   1. no plugin cache (plugins.dat removed)
#   2. invalid plugin cache (plugins.dat holds garbage)
#   3. the packaged plugin cache, after the zip round trip
# The app exits 7 when its largest UI-thread gap is over 250 ms. Each case writes one
# ::notice line with the app's report, so the numbers are visible in CI annotations even
# when the step passes. A failing case writes ::error and the step fails.
param(
    [Parameter(Mandatory = $true)][string]$Zip,
    [Parameter(Mandatory = $true)][string]$Clip,
    [string]$LogDir = (Join-Path $env:RUNNER_TEMP "cold-logs")
)
$ErrorActionPreference = "Stop"
# Non-ASCII characters are written as code points so this script stays plain ASCII.
$folder = "Vela Cold Gate " + [char]0x00E9 + " " + [char]0x6D4B + [char]0x8BD5
$base = Join-Path $env:RUNNER_TEMP $folder
$cases = @("no plugin cache", "invalid plugin cache", "packaged plugin cache")
$failed = 0
New-Item -ItemType Directory -Force -Path $LogDir | Out-Null
foreach ($case in $cases) {
    try {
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
        $id = [guid]::NewGuid().ToString("N")
        $outFile = Join-Path $env:RUNNER_TEMP "cold-$id.out.txt"
        $errFile = Join-Path $env:RUNNER_TEMP "cold-$id.err.txt"
        $exe = Join-Path $dir "vela-player.exe"
        $appLog = Join-Path $dir "vela-player.log"
        $proc = Start-Process -FilePath $exe -ArgumentList @("--selftest-cold", $clipCopy) -Wait -PassThru -NoNewWindow `
            -RedirectStandardOutput $outFile -RedirectStandardError $errFile
        $text = ""
        if (Test-Path $outFile) { $text = Get-Content $outFile -Raw }
        # Keep the app's own log for this case (uploaded by CI when the gate fails).
        if (Test-Path $appLog) {
            Copy-Item -Path $appLog -Destination (Join-Path $LogDir (($case -replace " ", "-") + ".log")) -Force
        }
        $report = (($text -split "`n") | Where-Object { $_ -match "window|gap|FAIL|stall|self-test" } | Select-Object -Last 3) -join " / "
        Write-Output "::notice title=cold gate ($case)::exit $($proc.ExitCode): $report"
        if ($proc.ExitCode -ne 0) { throw "exit code $($proc.ExitCode): $report" }
        if ($text -notmatch "window played") { throw "the window did not report a played clip" }
    } catch {
        $failed++
        if ($appLog -and (Test-Path $appLog)) { Copy-Item -Path $appLog -Destination (Join-Path $LogDir (($case -replace " ", "-") + ".log")) -Force -ErrorAction SilentlyContinue }
        $msg = ($_.Exception.Message -replace "[\r\n]+", " ")
        Write-Output "::error title=cold gate ($case)::$msg"
    }
}
Remove-Item -Recurse -Force $base -ErrorAction SilentlyContinue
if ($failed -gt 0) { throw "cold start gate failed in $failed of $($cases.Count) cases" }
Write-Output "cold gate: all three cases passed"
