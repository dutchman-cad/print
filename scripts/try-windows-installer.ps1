# Run in an interactive Windows PowerShell 5.1 session on a disposable x64 CI user.
# powershell -NoProfile -File scripts/try-windows-installer.ps1 -Pictures .lane\wizard-pages
# Builds only synthetic programs. Never starts Print or connects to a printer.
# -AllowAdministrator is for GitHub's Windows machines, whose only user is an administrator.
# It then doesn't prove that a standard user can install, only that nothing is written machine-wide.
param([Parameter(Mandatory = $true)][string]$Pictures, [switch]$AllowAdministrator)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$root = Split-Path $PSScriptRoot -Parent
$work = Join-Path $root '.lane\try-windows-installer'
New-Item -ItemType Directory -Force (Join-Path $work 'tmp') | Out-Null
$env:TEMP = Join-Path $work 'tmp'
$env:TMP = $env:TEMP
$install = Join-Path $env:LOCALAPPDATA 'Programs\Dutchman Print'
$data = Join-Path $env:LOCALAPPDATA 'dutchman-print'
$keyName = 'Software\Microsoft\Windows\CurrentVersion\Uninstall\{1D680DAF-839B-4942-A8AC-7A7A13FEA594}_is1'
$registry = [Microsoft.Win32.RegistryKey]::OpenBaseKey('CurrentUser', 'Registry64')
$shortcut = Join-Path ([Environment]::GetFolderPath('Programs')) 'Dutchman Print.lnk'
$desktop = Join-Path ([Environment]::GetFolderPath('Desktop')) 'Dutchman Print.lnk'
$children = @()
$script:wizardWindow = [IntPtr]::Zero

function Assert($condition, [string]$message) {
    if (-not $condition) { throw $message }
}
function UserPath {
    $key = $registry.OpenSubKey('Environment')
    try { return [string]$key.GetValue('Path', '', 'DoNotExpandEnvironmentNames') }
    finally { $key.Dispose() }
}
function SetUserPath([string]$value) {
    $key = $registry.CreateSubKey('Environment')
    try { $key.SetValue('Path', $value, 'ExpandString') }
    finally { $key.Dispose() }
}
function PathCount {
    return @((UserPath).Split(';') | Where-Object { $_ -ieq $install }).Count
}
function Run([string]$file, [string[]]$arguments, [int]$expected = 0) {
    $process = Start-Process -FilePath $file -ArgumentList $arguments -PassThru
    if (-not $process.WaitForExit(120000)) { throw "Timed out: $file" }
    Assert ($process.ExitCode -eq $expected) "Expected exit $expected, got $($process.ExitCode): $file"
}
function SetupFile([string]$version) {
    return Join-Path $root "dist\dutchman-print-$version-x86_64-pc-windows-msvc-setup.exe"
}
function Install([string]$version, [string[]]$extra = @(), [int]$expected = 0) {
    Run (SetupFile $version) (@('/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART', '/SP-',
        "/LOG=`"$work\install-$version.log`"") + $extra) $expected
}
function Uninstall([string[]]$extra = @(), [int]$expected = 0) {
    # /SILENT keeps the original uninstaller process waiting for its child.
    Run (Join-Path $install 'unins000.exe') (@('/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART',
        "/LOG=`"$work\uninstall.log`"") + $extra) $expected
}
function CheckInstalled([string]$version) {
    foreach ($name in @('dutchman-print.exe', 'dutchman-print-app.exe', 'LICENSE', 'NOTICE',
        'THIRD-PARTY-NOTICES.txt', 'RUST-LIBRARY-NOTICES.html', 'README.txt', 'DutchmanPrint.ico')) {
        Assert (Test-Path (Join-Path $install $name)) "Missing installed file: $name"
    }
    Assert (Test-Path $shortcut) 'Start menu shortcut missing'
    $link = (New-Object -ComObject WScript.Shell).CreateShortcut($shortcut)
    Assert ($link.TargetPath -ieq (Join-Path $install 'dutchman-print-app.exe')) 'Wrong shortcut target'
    Assert (-not (Test-Path $desktop)) 'Desktop shortcut should be off by default'
    $entry = $registry.OpenSubKey($keyName)
    Assert ($null -ne $entry) 'Per-user uninstall entry missing'
    try {
        Assert ($entry.GetValue('DisplayName') -eq 'Dutchman Print') 'Wrong app name'
        Assert ($entry.GetValue('Publisher') -eq 'Dutchman CAD') 'Wrong publisher'
        Assert ($entry.GetValue('DisplayVersion') -eq $version) 'Wrong version'
        Assert ($entry.GetValue('EstimatedSize') -gt 0) 'Installed size missing'
        Assert ($entry.GetValue('URLInfoAbout') -eq 'https://github.com/dutchman-cad/print') 'Home page missing'
        Assert ($entry.GetValue('DisplayIcon') -like '*DutchmanPrint.ico*') 'Installed apps icon missing'
    } finally { $entry.Dispose() }
    $machine = [Microsoft.Win32.RegistryKey]::OpenBaseKey('LocalMachine', 'Registry64')
    try {
        $entry = $machine.OpenSubKey($keyName)
        Assert ($null -eq $entry) 'Installer wrote a machine-wide uninstall entry'
        if ($entry) { $entry.Dispose() }
    } finally { $machine.Dispose() }
}

# Page capture uses the local wizard window and keyboard only. No browser or network.
Add-Type -AssemblyName System.Windows.Forms, System.Drawing, UIAutomationClient, UIAutomationTypes
Add-Type @'
using System;
using System.Runtime.InteropServices;
public static class PrintWizardWindow {
    [StructLayout(LayoutKind.Sequential)] public struct Rect { public int L, T, R, B; }
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr w, out Rect r);
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr w);
}
'@
function WizardElement($process) {
    # Inno's bootstrap launches a child which owns the actual wizard window.
    $candidates = @($process)
    $descendants = @(Get-CimInstance Win32_Process -Filter "ParentProcessId=$($process.Id)")
    foreach ($child in $descendants) {
        $candidate = Get-Process -Id $child.ProcessId -ErrorAction SilentlyContinue
        if ($candidate) { $candidates += $candidate }
    }
    foreach ($candidate in $candidates) {
        $candidate.Refresh()
        if ($candidate.MainWindowHandle -ne 0) {
            $script:wizardWindow = $candidate.MainWindowHandle
            return [System.Windows.Automation.AutomationElement]::FromHandle($script:wizardWindow)
        }
    }
    return $null
}
function WaitText($process, [string]$text) {
    $deadline = [DateTime]::UtcNow.AddSeconds(30)
    do {
        Assert (-not $process.HasExited) 'Wizard exited before the expected page'
        $element = WizardElement $process
        if ($element) {
            $nodes = $element.FindAll([System.Windows.Automation.TreeScope]::Descendants,
                [System.Windows.Automation.Condition]::TrueCondition)
            foreach ($node in $nodes) {
                if (-not $node.Current.IsOffscreen -and $node.Current.Name -like "*$text*") { return }
            }
        }
        Start-Sleep -Milliseconds 20
    } while ([DateTime]::UtcNow -lt $deadline)
    throw "Wizard page was not found: $text"
}
function Capture($process, [string]$name) {
    $rect = New-Object PrintWizardWindow+Rect
    Assert ([PrintWizardWindow]::GetWindowRect($script:wizardWindow, [ref]$rect)) 'Wizard bounds unavailable'
    $bitmap = New-Object System.Drawing.Bitmap ($rect.R - $rect.L), ($rect.B - $rect.T)
    $graphics = [Drawing.Graphics]::FromImage($bitmap)
    try {
        $graphics.CopyFromScreen($rect.L, $rect.T, 0, 0, $bitmap.Size)
        $bitmap.Save((Join-Path $Pictures "$name.png"), [Drawing.Imaging.ImageFormat]::Png)
    } finally { $graphics.Dispose(); $bitmap.Dispose() }
}
function Keys($process, [string]$keys, [int]$delay = 200) {
    Assert ([PrintWizardWindow]::SetForegroundWindow($script:wizardWindow)) 'Cannot focus the wizard'
    [Windows.Forms.SendKeys]::SendWait($keys)
    if ($delay -gt 0) { Start-Sleep -Milliseconds $delay }
}
function ClearLaunchCheckbox($process) {
    $element = WizardElement $process
    $nodes = $element.FindAll([System.Windows.Automation.TreeScope]::Descendants,
        [System.Windows.Automation.Condition]::TrueCondition)
    foreach ($node in $nodes) {
        if (-not $node.Current.IsOffscreen -and $node.Current.Name -eq 'Open Dutchman Print now') {
            $toggle = $node.GetCurrentPattern([System.Windows.Automation.TogglePattern]::Pattern)
            if ($toggle.Current.ToggleState -eq [System.Windows.Automation.ToggleState]::On) {
                $node.SetFocus()
                Keys $process ' '
            }
            return
        }
    }
    throw 'The launch checkbox was not found'
}
function CaptureWizard([string]$theme) {
    $process = Start-Process (SetupFile '0.1.0') -ArgumentList '/SP-' -PassThru
    try {
        WaitText $process 'Welcome to the Dutchman Print'
        Capture $process "$theme-01-welcome"
        Keys $process '%n'
        WaitText $process 'License Agreement'
        Capture $process "$theme-02-license"
        Keys $process '%a'
        Keys $process '%n'
        WaitText $process 'Select Additional Tasks'
        Capture $process "$theme-03-tasks"
        Keys $process '%n'
        WaitText $process 'Ready to Install'
        Capture $process "$theme-04-ready"
        # Slow the synthetic install with a large notice file to make the progress page visible.
        Keys $process '%i' 0
        WaitText $process 'Please wait while Setup installs'
        Capture $process "$theme-05-progress"
        WaitText $process 'Completing the Dutchman Print'
        Capture $process "$theme-06-finish"
        # Clear the only finish-page checkbox using the keyboard; never launch even the stand-in.
        ClearLaunchCheckbox $process
        Keys $process '{TAB}'
        Keys $process '{ENTER}'
        if (-not $process.WaitForExit(30000)) { throw 'Wizard did not finish' }
        Assert ($process.ExitCode -eq 0) 'Interactive setup failed'
    } finally {
        if (-not $process.HasExited) { $process.Kill(); $process.WaitForExit() }
    }
}

Assert ($env:OS -eq 'Windows_NT') 'Run on Windows x64'
Assert ([Environment]::Is64BitOperatingSystem -and $env:PROCESSOR_ARCHITECTURE -eq 'AMD64') 'Run on an x64 PC'
Assert ($PSVersionTable.PSEdition -eq 'Desktop') 'Use Windows PowerShell 5.1, not pwsh'
$principal = New-Object Security.Principal.WindowsPrincipal ([Security.Principal.WindowsIdentity]::GetCurrent())
Assert ($AllowAdministrator -or -not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) `
    'Run as a non-elevated CI user to verify installation without administrator rights'
$oldEntry = $registry.OpenSubKey($keyName)
Assert ($null -eq $oldEntry -and -not (Test-Path $install) -and -not (Test-Path $data) -and
    -not (Test-Path $shortcut) -and -not (Test-Path $desktop)) 'Use a clean CI user; existing Print files were found'
Assert ((PathCount) -eq 0) 'Use a clean CI user; the install folder is already on PATH'
New-Item -ItemType Directory -Force -Path $work, $Pictures | Out-Null
$Pictures = (Resolve-Path $Pictures).Path
$beforePath = UserPath
$environmentKey = $registry.OpenSubKey('Environment')
try {
    $hadPath = $environmentKey.GetValueNames() -contains 'Path'
    $pathKind = if ($hadPath) { $environmentKey.GetValueKind('Path') } else { 'ExpandString' }
} finally { $environmentKey.Dispose() }
$binaries = Join-Path $work 'binaries'
New-Item -ItemType Directory -Force $binaries | Out-Null
$source = @'
using System;
using System.Threading;
public class SyntheticPrint {
    public static void Main(string[] args) {
        if (Array.IndexOf(args, "--hold") >= 0) Thread.Sleep(Timeout.Infinite);
    }
}
'@
Add-Type -TypeDefinition $source -OutputAssembly (Join-Path $binaries 'dutchman-print-app.exe') -OutputType WindowsApplication
Copy-Item (Join-Path $binaries 'dutchman-print-app.exe') (Join-Path $binaries 'dutchman-print.exe')
'Synthetic third-party notices.' | Set-Content (Join-Path $binaries 'THIRD-PARTY-NOTICES.txt')
# Deterministic incompressible synthetic text gives the progress-page capture time to run.
$random = New-Object Random 42
$bytes = New-Object byte[] (24 * 1024 * 1024)
$random.NextBytes($bytes)
[IO.File]::WriteAllText((Join-Path $binaries 'RUST-LIBRARY-NOTICES.html'),
    '<html><body>' + [Convert]::ToBase64String($bytes) + '</body></html>')
foreach ($version in @('0.1.0-rc.1', '0.1.0')) {
    & python (Join-Path $PSScriptRoot 'windows-installer.py') $version $binaries
    Assert ($LASTEXITCODE -eq 0) "Could not build $version installer"
}

$personalize = 'Software\Microsoft\Windows\CurrentVersion\Themes\Personalize'
$themeKey = $registry.CreateSubKey($personalize)
$previousTheme = $themeKey.GetValue('AppsUseLightTheme', $null)
try {
    Install '0.1.0-rc.1'
    CheckInstalled '0.1.0-rc.1'
    Install '0.1.0-rc.1'
    Assert ((PathCount) -eq 1) 'Repeated installation duplicated PATH'
    New-Item -ItemType Directory $data | Out-Null
    $marker = Join-Path $data 'synthetic-job.txt'
    'Keep this synthetic job.' | Set-Content $marker
    $other = Join-Path $work 'other'
    New-Item -ItemType Directory -Force $other | Out-Null
    Copy-Item (Join-Path $binaries 'dutchman-print.exe') $other
    $outside = Start-Process (Join-Path $other 'dutchman-print.exe') '--hold' -PassThru
    $app = Start-Process (Join-Path $install 'dutchman-print-app.exe') '--hold' -PassThru
    $cli = Start-Process (Join-Path $install 'dutchman-print.exe') '--hold' -PassThru
    $children = @($outside, $app, $cli)
    Install '0.1.0' @() 7
    CheckInstalled '0.1.0-rc.1'
    Assert (-not $app.HasExited -and -not $cli.HasExited) 'Refused setup closed Print'
    Install '0.1.0' @('/CLOSEPRINT')
    Assert ($app.WaitForExit(1000) -and $cli.WaitForExit(1000)) 'Installed Print was not closed'
    Assert (-not $outside.HasExited) 'A program outside the install folder was closed'
    CheckInstalled '0.1.0'
    Assert ((Get-Content $marker) -eq 'Keep this synthetic job.') 'Upgrade lost job data'
    Assert ((PathCount) -eq 1) 'Upgrade duplicated PATH'
    Install '0.1.0-rc.1' @('/CLOSEPRINT') 1
    CheckInstalled '0.1.0'
    $app = Start-Process (Join-Path $install 'dutchman-print-app.exe') '--hold' -PassThru
    $children += $app
    Uninstall @() 1
    Assert (-not $app.HasExited) 'Refused uninstall closed Print'
    CheckInstalled '0.1.0'
    Uninstall @('/CLOSEPRINT')
    Assert ($app.WaitForExit(1000)) 'Uninstall did not close Print'
    Assert (-not $outside.HasExited) 'Uninstall closed a program outside the install folder'
    Assert (-not (Test-Path (Join-Path $install 'dutchman-print.exe'))) 'Program was not removed'
    Assert (-not (Test-Path $shortcut)) 'Shortcut was not removed'
    Assert ($null -eq $registry.OpenSubKey($keyName)) 'Uninstall entry was not removed'
    Assert ((PathCount) -eq 0 -and (UserPath) -ceq $beforePath) 'Uninstall changed unrelated PATH entries'
    Assert ((Get-Content $marker) -eq 'Keep this synthetic job.') 'Uninstall lost job data'
    foreach ($theme in @('light', 'dark')) {
        $themeKey.SetValue('AppsUseLightTheme', [int]($theme -eq 'light'), 'DWord')
        CaptureWizard $theme
        Uninstall @('/CLOSEPRINT')
    }
    Install '0.1.0' @('/TASKS="desktopicon"')
    Assert (Test-Path $desktop) 'Selected desktop shortcut was not created'
    Assert ((PathCount) -eq 0) 'Deselected PATH task added an entry'
    Uninstall @('/CLOSEPRINT')
    Assert (-not (Test-Path $desktop)) 'Desktop shortcut was not removed'

    # A neighboring path and a trailing empty component must survive removal exactly.
    $edgePath = "$beforePath;$install-tools;;"
    SetUserPath $edgePath
    Install '0.1.0' @('/TASKS="userpath"')
    Assert ((PathCount) -eq 1) 'PATH entry missing in the edge-case install'
    Install '0.1.0' @('/TASKS="userpath"')
    Assert ((PathCount) -eq 1) 'Edge-case install duplicated PATH'
    Uninstall @('/CLOSEPRINT')
    Assert ((UserPath) -ceq $edgePath) 'Uninstall changed a neighboring PATH entry or empty component'

    $preexistingPath = "$beforePath;$install"
    SetUserPath $preexistingPath
    Install '0.1.0' @('/TASKS="userpath"')
    Assert ((PathCount) -eq 1) 'Installer duplicated a pre-existing entry'
    Uninstall @('/CLOSEPRINT')
    Assert ((UserPath) -ceq $preexistingPath) 'Uninstall removed a pre-existing PATH entry'
    SetUserPath $beforePath

    Install '0.1.0' @('/TASKS="userpath"')
    Install '0.1.0' @('/TASKS=""')
    Assert ((PathCount) -eq 0) 'Opting out on upgrade left the installer-owned PATH entry'
    Uninstall @('/CLOSEPRINT')
    Assert ((Get-Content $marker) -eq 'Keep this synthetic job.') 'Later installs lost job data'
    Write-Output "Windows installer smoke tests passed. Review wizard pictures in $Pictures."
} finally {
    foreach ($child in $children) {
        if (-not $child.HasExited) { $child.Kill(); $child.WaitForExit() }
    }
    if ($null -eq $previousTheme) { $themeKey.DeleteValue('AppsUseLightTheme', $false) }
    else { $themeKey.SetValue('AppsUseLightTheme', $previousTheme, 'DWord') }
    $environmentKey = $registry.CreateSubKey('Environment')
    try {
        if ($hadPath) { $environmentKey.SetValue('Path', $beforePath, $pathKind) }
        else { $environmentKey.DeleteValue('Path', $false) }
    } finally { $environmentKey.Dispose() }
    $themeKey.Dispose()
    $registry.Dispose()
}
