param([string]$Run)
$ErrorActionPreference = 'Stop'
$shots = Join-Path $PWD 'shots'
New-Item -ItemType Directory -Force $shots | Out-Null
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
function Shot($name) {
    $b = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
    $image = New-Object System.Drawing.Bitmap $b.Width, $b.Height
    $g = [System.Drawing.Graphics]::FromImage($image)
    $g.CopyFromScreen($b.Location, [System.Drawing.Point]::Empty, $b.Size)
    $image.Save((Join-Path $shots "$name.png"))
    $g.Dispose(); $image.Dispose()
}
[System.Environment]::OSVersion.VersionString

# The download as a user gets it: the zip with its checksum, unpacked in a folder with a space.
$get = Join-Path $env:USERPROFILE 'Downloads\Dutchman Print'
New-Item -ItemType Directory -Force $get | Out-Null
gh run download $Run -R $env:GITHUB_REPOSITORY -n dutchman-print-x86_64-pc-windows-msvc -D $get
if ($LASTEXITCODE) { throw 'download failed' }
$zip = Get-ChildItem $get -Filter *.zip
$want = (Get-Content "$($zip.FullName).sha256").Split(' ')[0]
$have = (Get-FileHash $zip.FullName -Algorithm SHA256).Hash
if ($want -ne $have) { throw "checksum differs: $want $have" }
"checksum ok $have"
Expand-Archive $zip.FullName $get
$exe = (Get-ChildItem $get -Recurse -Filter dutchman-print.exe).FullName
$env:PATH = "$env:SystemRoot\System32;$env:SystemRoot"
Set-Location (Split-Path $exe)

# A double-click in Explorer.
Start-Process explorer.exe "`"$exe`""
Start-Sleep 5
Shot '1-double-click'

# The quick start from the README.
$readme = Get-Content README.md -Raw
$toml = [regex]::Match($readme.Substring($readme.IndexOf('## Quick start')), '(?s)```toml\r?\n(.*?)```').Groups[1].Value
[System.IO.File]::WriteAllText("$PWD\config.toml", $toml)
foreach ($command in @('--version'), @('--config', 'config.toml', 'config-check'), @('--config', 'config.toml', 'printers')) {
    "> dutchman-print $command"
    & $exe @command
    if ($LASTEXITCODE) { throw "exit code $LASTEXITCODE" }
}

# The service in its own window, then its farm page.
$data = Join-Path $env:USERPROFILE 'print-data'
$service = Start-Process $exe -ArgumentList '--config', 'config.toml', 'serve', '--data-dir', "`"$data`"" -PassThru
$up = $false
foreach ($i in 1..60) {
    Start-Sleep 1
    if ($service.HasExited) { Shot '2-serve-ended'; throw "serve ended with $($service.ExitCode)" }
    try { $health = Invoke-RestMethod http://127.0.0.1:8730/healthz -TimeoutSec 2; $up = $true; break } catch {}
}
if (-not $up) { Shot '2-serve-not-up'; throw 'serve did not answer' }
"serve answered after $i s: $($health | ConvertTo-Json -Compress)"
Start-Sleep 2
Shot '2-serve-window'
$edge = "${env:ProgramFiles(x86)}\Microsoft\Edge\Application\msedge.exe"
Start-Process $edge '--no-first-run', '--new-window', 'http://127.0.0.1:8730/'
Start-Sleep 12
Shot '3-farm-page'

# Close the window as a person would. Windows 11 shows it in the Terminal app, which owns it.
Add-Type @"
using System; using System.Text; using System.Collections.Generic; using System.Runtime.InteropServices;
public static class Win {
  delegate bool Each(IntPtr h, IntPtr p);
  [DllImport("user32.dll")] static extern bool EnumWindows(Each f, IntPtr p);
  [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetWindowText(IntPtr h, StringBuilder s, int n);
  [DllImport("user32.dll")] public static extern bool PostMessage(IntPtr h, uint m, IntPtr w, IntPtr l);
  public static Dictionary<IntPtr, string> Titles() {
    var all = new Dictionary<IntPtr, string>();
    EnumWindows((h, p) => { var s = new StringBuilder(512); GetWindowText(h, s, 512);
      if (IsWindowVisible(h) && s.Length > 0) all[h] = s.ToString(); return true; }, IntPtr.Zero);
    return all;
  }
}
"@
$titles = [Win]::Titles()
$titles.Values | ForEach-Object { "window: $_" }
$own = @($titles.Keys | Where-Object { $titles[$_] -like '*dutchman-print*' })
if ($own.Count -ne 1) { Shot '4-window-not-found'; throw "$($own.Count) windows of Print found" }
[void][Win]::PostMessage($own[0], 0x0010, [IntPtr]::Zero, [IntPtr]::Zero)
if (-not $service.WaitForExit(20000)) {
    Shot '4-still-running'
    Stop-Process -Id $service.Id
    throw 'serve still runs after closing its window'
}
"serve ended after closing its window, exit code $($service.ExitCode)"
Start-Sleep 1
Shot '4-closed'
Get-ChildItem $data | Select-Object Name, Length | Format-Table | Out-String

# The same folder again: nothing may be left locked.
$again = Start-Process $exe -ArgumentList '--config', 'config.toml', 'serve', '--data-dir', "`"$data`"" -PassThru
Start-Sleep 5
if ($again.HasExited) { throw "the second start ended with $($again.ExitCode)" }
"second start answers: $(Invoke-RestMethod http://127.0.0.1:8730/healthz -TimeoutSec 5 | ConvertTo-Json -Compress)"
Stop-Process -Id $again.Id
