# Opens the app on an Android phone and in a window on this computer, so that the
# two can reach each other through a relay on this computer and no outside server
# is needed. Ends when the window is closed.
#
# Needs the programs that README.md describes under "Start", also
#   cargo build -p connect-app --example local_relay
# and a development build of the app on the phone. Only such a build accepts the
# address of the relay. Without -Serial the only connected phone is used.
#
# The phone reaches the relay through adb, so it must stay connected.

param(
    [string]$Serial,
    # Contacts remember the address of the relay, so it should stay the same.
    [int]$Port = 3340
)

$ErrorActionPreference = 'Stop'
$root = Resolve-Path (Join-Path $PSScriptRoot '..\..')
$programs = Join-Path $root 'target\debug'
$package = 'dev.connect.messenger'

$adb = Get-Command adb -ErrorAction SilentlyContinue | Select-Object -First 1 -ExpandProperty Source
if (-not $adb) { $adb = Join-Path $env:LOCALAPPDATA 'Android\Sdk\platform-tools\adb.exe' }
$phone = if ($Serial) { @('-s', $Serial) } else { @() }

function Invoke-Phone {
    $answer = & $adb @phone @args
    if ($LASTEXITCODE -ne 0) { throw "adb $args failed. See 'adb devices'." }
    $answer
}

$start = New-Object System.Diagnostics.ProcessStartInfo
$start.FileName = Join-Path $programs 'examples\local_relay.exe'
$start.Arguments = $Port
$start.UseShellExecute = $false
$start.CreateNoWindow = $true
$start.RedirectStandardInput = $true
$start.RedirectStandardOutput = $true
$relay = [System.Diagnostics.Process]::Start($start)

try {
    $address = $relay.StandardOutput.ReadLine()
    if ($address -ne "http://127.0.0.1:$Port") {
        throw "The local relay did not start on port $Port. Build the example local_relay again, or choose another port."
    }
    $null = Invoke-Phone reverse "tcp:$Port" "tcp:$Port"
    $null = Invoke-Phone shell "run-as $package sh -c 'echo CONNECT_RELAYS=$address > test-settings'"
    # The app reads the setting when it starts.
    $null = Invoke-Phone shell "am force-stop $package"
    $null = Invoke-Phone shell "am start -n $package/.MainActivity"

    $folder = Join-Path $root '.profiles\computer'
    $arguments = "--profile `"$folder`" --relays $address"
    $app = Start-Process (Join-Path $programs 'connect-app.exe') -ArgumentList $arguments -PassThru
    Write-Host 'The app is open on the phone and on this computer. Close the window to finish.'
    $app | Wait-Process
}
finally {
    & $adb @phone reverse --remove "tcp:$Port" 2>$null
    # The relay ends when its input does.
    $relay.StandardInput.Close()
    if (-not $relay.WaitForExit(10000)) { $relay.Kill() }
}
