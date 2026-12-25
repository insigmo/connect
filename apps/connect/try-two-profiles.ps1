# Opens two windows of the app with two test profiles that can reach each other
# through a relay on this computer, so no outside server is needed. The profiles
# stay in .profiles for the next time. Ends when both windows are closed.
#
# Needs the programs that README.md describes under "Start", and
#   cargo build -p connect-app --example local_relay

$ErrorActionPreference = 'Stop'
$root = Resolve-Path (Join-Path $PSScriptRoot '..\..')
$programs = Join-Path $root 'target\debug'

$start = New-Object System.Diagnostics.ProcessStartInfo
$start.FileName = Join-Path $programs 'examples\local_relay.exe'
$start.UseShellExecute = $false
$start.CreateNoWindow = $true
$start.RedirectStandardInput = $true
$start.RedirectStandardOutput = $true
$relay = [System.Diagnostics.Process]::Start($start)

try {
    $address = $relay.StandardOutput.ReadLine()
    if (-not $address) { throw 'The local relay did not start.' }
    $apps = foreach ($name in 'first', 'second') {
        $profile_folder = Join-Path $root ".profiles\$name"
        $arguments = "--profile `"$profile_folder`" --relays $address --loopback"
        Start-Process (Join-Path $programs 'connect-app.exe') -ArgumentList $arguments -PassThru
    }
    Write-Host 'Two windows are open. Close both to finish.'
    $apps | Wait-Process
}
finally {
    # The relay ends when its input does.
    $relay.StandardInput.Close()
    if (-not $relay.WaitForExit(10000)) { $relay.Kill() }
}
