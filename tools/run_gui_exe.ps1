# Runs a Windows GUI-subsystem program, waits for it, and checks its output.
#
# Usage (in a pwsh step):
#   & tools\run_gui_exe.ps1 -Exe target\release\vela-player.exe -Arguments @("--selftest") -Expect "libVLC"
#
# A GUI-subsystem exe does not get a console from PowerShell, so its output is written
# to files with Start-Process -Wait, and the exit code comes from the process itself.
# Fails when the exit code is not 0 or, when -Expect is given, the output does not match it.
param(
    [Parameter(Mandatory = $true)][string]$Exe,
    [string[]]$Arguments = @(),
    [string]$Expect = ""
)
$ErrorActionPreference = "Stop"
$Exe = (Resolve-Path $Exe).Path
$id = [guid]::NewGuid().ToString("N")
$outFile = Join-Path $env:RUNNER_TEMP "run-$id.out.txt"
$errFile = Join-Path $env:RUNNER_TEMP "run-$id.err.txt"
$proc = Start-Process -FilePath $Exe -ArgumentList $Arguments -Wait -PassThru -NoNewWindow `
    -RedirectStandardOutput $outFile -RedirectStandardError $errFile
$text = ""
if (Test-Path $outFile) { $text = Get-Content $outFile -Raw }
$errText = ""
if (Test-Path $errFile) { $errText = Get-Content $errFile -Raw }
if ($text) { Write-Output $text.TrimEnd() }
# Failed rows also become workflow error annotations, so the reason is visible without the log.
if ($text) {
    foreach ($row in ($text -split "`n")) {
        if ($row -match "FAIL" -and $row -notmatch "self-test:") { Write-Output ("::error title=" + (Split-Path $Exe -Leaf) + "::" + $row.Trim()) }
    }
}
if ($errText) { Write-Output "stderr: $($errText.TrimEnd())" }
if ($proc.ExitCode -ne 0) { throw "$(Split-Path $Exe -Leaf) $($Arguments -join ' ') exited with code $($proc.ExitCode)" }
if ($Expect -and -not ($text -match $Expect)) { throw "output of $(Split-Path $Exe -Leaf) did not contain '$Expect'" }
Write-Output "ok: $(Split-Path $Exe -Leaf) $($Arguments -join ' ') finished"
