# Takes a picture of the main window of one process, and only of that window. Says how
# many colours it has in a rectangle of its inside, and gives a hash of them.
#
#   window-picture.ps1 <process> <file.png> <left,top,width,height>

param([int]$Process, [string]$File, [string]$Room)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing
Add-Type @'
using System;
using System.Runtime.InteropServices;
public static class Window {
  public struct Area { public int Left, Top, Right, Bottom; }
  public struct Place { public int X, Y; }
  [DllImport("user32.dll")] public static extern bool SetProcessDpiAwarenessContext(IntPtr value);
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr window, out Area area);
  [DllImport("user32.dll")] public static extern bool ClientToScreen(IntPtr window, ref Place place);
  [DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr window, IntPtr target, uint flags);
}
'@
# Per monitor, version 2: real pixels.
[void][Window]::SetProcessDpiAwarenessContext([IntPtr](-4))
$window = (Get-Process -Id $Process).MainWindowHandle
$area = New-Object Window+Area
$inside = New-Object Window+Place
[void][Window]::GetWindowRect($window, [ref]$area)
[void][Window]::ClientToScreen($window, [ref]$inside)
$picture = New-Object Drawing.Bitmap ($area.Right - $area.Left), ($area.Bottom - $area.Top)
$graphics = [Drawing.Graphics]::FromImage($picture)
$target = $graphics.GetHdc()
# 2: also what the graphics chip has drawn.
$isDone = [Window]::PrintWindow($window, $target, 2)
$graphics.ReleaseHdc($target)
if (-not $isDone) { throw 'the window gave no picture' }
$left, $top, $width, $height = $Room.Split(',') | ForEach-Object { [int]$_ }
$left += $inside.X - $area.Left
$top += $inside.Y - $area.Top
$colours = foreach ($row in 1..15) {
  foreach ($column in 1..31) {
    $picture.GetPixel($left + $width * $column / 32, $top + $height * $row / 16).ToArgb()
  }
}
$picture.Save($File)
$bytes = [Text.Encoding]::UTF8.GetBytes($colours -join ',')
$hash = [BitConverter]::ToString([Security.Cryptography.SHA256]::Create().ComputeHash($bytes)).Substring(0, 23)
@{ colours = ($colours | Sort-Object -Unique).Count; hash = $hash } | ConvertTo-Json -Compress
