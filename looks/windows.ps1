# A new user's first minute on Windows with the real installer.
$ErrorActionPreference = 'Stop'
$shots = Join-Path $PWD 'shots'; New-Item -ItemType Directory -Force $shots | Out-Null
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
function Shot($name) {
    $b = [Windows.Forms.Screen]::PrimaryScreen.Bounds
    $image = New-Object Drawing.Bitmap $b.Width, $b.Height
    $g = [Drawing.Graphics]::FromImage($image)
    $g.CopyFromScreen($b.Location, [Drawing.Point]::Empty, $b.Size)
    $image.Save((Join-Path $shots "$name.png")); $g.Dispose(); $image.Dispose()
}
function Health { try { Invoke-RestMethod http://127.0.0.1:8730/healthz -TimeoutSec 2 } catch { $null } }
$setup = Get-ChildItem get -Filter *-setup.exe
$want = (Get-Content "$($setup.FullName).sha256").Split(' ')[0]
if ($want -ne (Get-FileHash $setup.FullName).Hash) { throw 'checksum differs' }
"checksum ok, $($setup.Length) bytes, $($setup.VersionInfo.FileDescription) $($setup.VersionInfo.ProductVersion)"
Start-Process explorer.exe (Resolve-Path get).Path; Start-Sleep 5; Shot '1-download-folder'
$p = Start-Process $setup.FullName '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART' -PassThru -Wait
if ($p.ExitCode) { throw "setup ended with $($p.ExitCode)" }
$folder = Join-Path $env:LOCALAPPDATA 'Programs\Dutchman Print'
Get-ChildItem $folder | Format-Table Name, Length | Out-String
foreach ($name in 'dutchman-print.exe', 'dutchman-print-app.exe') {
    $file = Join-Path $folder $name
    $info = (Get-Item $file).VersionInfo
    "$name : $($info.FileDescription) $($info.FileVersion), $($info.CompanyName)"
    [Drawing.Icon]::ExtractAssociatedIcon($file).ToBitmap().Save((Join-Path $shots "icon-$name.png"))
}
Start-Process explorer.exe $folder; Start-Sleep 4; Shot '2-installed-folder'
$link = Join-Path ([Environment]::GetFolderPath('Programs')) 'Dutchman Print.lnk'
# Edge's own welcome pages would cover the page.
New-Item -Force HKLM:\SOFTWARE\Policies\Microsoft\Edge | Out-Null
Set-ItemProperty HKLM:\SOFTWARE\Policies\Microsoft\Edge HideFirstRunExperience 1 -Type DWord
Start-Process $link
$health = $null
foreach ($i in 1..40) { Start-Sleep 1; $health = Health; if ($health) { break } }
if (-not $health) { Shot '3-not-up'; throw 'the app did not answer' }
"answered after $i s: $($health | ConvertTo-Json -Compress)"
Start-Sleep 15; Shot '3-first-open'
$ids = @(Get-Process dutchman-print-app).Id
"running: $ids"
Start-Process $link; Start-Sleep 8; Shot '4-second-open'
"running after a second open: $(@(Get-Process dutchman-print-app).Id)"
$q = Start-Process (Join-Path $folder 'dutchman-print-app.exe') '--quit' -PassThru -Wait
"quit: $($q.ExitCode)"
Start-Sleep 2
if (Health) { throw 'still answers after quit' }
$u = Start-Process (Join-Path $folder 'unins000.exe') '/SILENT', '/SUPPRESSMSGBOXES' -PassThru -Wait
"uninstall: $($u.ExitCode)"
Start-Sleep 3
if (Test-Path (Join-Path $folder 'dutchman-print.exe')) { throw 'program left behind' }
$data = Join-Path $env:LOCALAPPDATA 'dutchman-print'
"data kept: $(Test-Path $data)"
# The next step needs a user without Print files. This is this throwaway machine's own test data.
Remove-Item -Recurse -Force $data
