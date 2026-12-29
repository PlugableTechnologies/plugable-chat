# Take the guide pictures from the INSTALLED app on Windows: the same pictures.json as mac-pictures.swift, driven by
# visible names through Windows UI Automation. Needs a logged-on desktop. Only the process started here is driven.
#   windows-pictures.ps1 -Exe "C:\Program Files\plugable-chat\plugable-chat.exe" -Files <tester-files> -Out <dir> [-Only a,b] [-NoModel]
# Windows PowerShell 5.1, which ships the UI Automation assemblies. Exit 1 if any session failed.
param(
    [Parameter(Mandatory)][string]$Exe,
    [Parameter(Mandatory)][string]$Files,
    [Parameter(Mandatory)][string]$Out,
    [string]$Only = "",
    [string]$Signed = "",   # a signed installer: also photograph its Digital Signatures tab
    [switch]$NoModel   # a computer with no chat model: skip the sessions that need answers
)
$ErrorActionPreference = "Stop"
Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes, System.Drawing
Add-Type -ReferencedAssemblies System.Drawing @"
using System; using System.Drawing; using System.Runtime.InteropServices;
public static class Win {
  public struct R { public int L, T, Rt, B; }
  [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
  [DllImport("user32.dll")] static extern bool PrintWindow(IntPtr h, IntPtr dc, uint flags);
  [DllImport("user32.dll")] public static extern bool MoveWindow(IntPtr h, int x, int y, int w, int t, bool repaint);
  [DllImport("dwmapi.dll")] static extern int DwmGetWindowAttribute(IntPtr h, int a, out R r, int size);
  [DllImport("user32.dll")] static extern bool GetWindowRect(IntPtr h, out R r);
  // The visible frame, without the invisible resize border Windows adds round a window.
  public static Rectangle Frame(IntPtr h) { R r; if (DwmGetWindowAttribute(h, 9, out r, 16) != 0) GetWindowRect(h, out r); return Rectangle.FromLTRB(r.L, r.T, r.Rt, r.B); }
  public static void Shoot(IntPtr h, string path) {
    R o; GetWindowRect(h, out o); Rectangle f = Frame(h);
    using (var all = new Bitmap(o.Rt - o.L, o.B - o.T)) {
      using (var g = Graphics.FromImage(all)) { IntPtr dc = g.GetHdc(); PrintWindow(h, dc, 2); g.ReleaseHdc(dc); }  // 2: include GPU-drawn web content
      using (var cut = all.Clone(new Rectangle(f.X - o.L, f.Y - o.T, f.Width, f.Height), all.PixelFormat)) cut.Save(path);
    }
  }
}
"@
[void][Win]::SetProcessDPIAware()
$A = [System.Windows.Automation.AutomationElement]
$T = [System.Windows.Automation.ControlType]
$Down = [System.Windows.Automation.TreeScope]::Descendants
$Clickable = @($T::Button, $T::Hyperlink, $T::CheckBox, $T::RadioButton, $T::ComboBox, $T::MenuItem, $T::TabItem, $T::Edit) | ForEach-Object { $_.Id }
New-Item -ItemType Directory -Force $Out | Out-Null

function Get-Root { $script:app.Refresh(); if ($script:app.HasExited) { throw "the app exited" }
    if ($script:app.MainWindowHandle -eq [IntPtr]::Zero) { return $null }
    return $A::FromHandle($script:app.MainWindowHandle) }

# "Name" is an exact match, "Name*" a prefix, "*part*" anything containing it; "Name#2" is the second match. Same rules as the Mac script.
function Find-Named([string]$Want, [bool]$Controls) {
    $nth = 1; $w = $Want
    if ($w -match '^(.*)#(\d+)$') { $w = $Matches[1]; $nth = [int]$Matches[2] }
    $root = Get-Root; if (-not $root) { return $null }
    $core = $w.Trim('*')
    foreach ($n in $root.FindAll($Down, [System.Windows.Automation.Condition]::TrueCondition)) {
        try { $c = $n.Current; $name = $c.Name.Trim(); $kind = $c.ControlType.Id } catch { continue }
        if ($Controls -and $kind -notin $Clickable) { continue }
        $hit = if ($w.StartsWith('*')) { $name.IndexOf($core, [StringComparison]::OrdinalIgnoreCase) -ge 0 }
               elseif ($w.EndsWith('*')) { $name.StartsWith($core, [StringComparison]::OrdinalIgnoreCase) }
               else { $name -eq $w }
        if ($hit) { $nth--; if ($nth -eq 0) { return $n } }
    }
    return $null
}
function Wait-Named([string]$Want, [bool]$Controls, [double]$Seconds, [switch]$Enabled) {
    $end = (Get-Date).AddSeconds($Seconds)
    do { $n = Find-Named $Want $Controls
        if ($n -and (-not $Enabled -or $n.Current.IsEnabled)) { return $n }
        Start-Sleep -Milliseconds 300 } while ((Get-Date) -lt $end)
    throw "never saw $Want"
}
function Get-Pattern($n, $p) { $o = $null; if ($n.TryGetCurrentPattern($p::Pattern, [ref]$o)) { return $o }; return $null }
function Show-Named($n) { $s = Get-Pattern $n ([System.Windows.Automation.ScrollItemPattern]); if ($s) { $s.ScrollIntoView(); Start-Sleep -Milliseconds 400 } }
function Press-Named($n) {
    Show-Named $n
    foreach ($p in @([System.Windows.Automation.InvokePattern], [System.Windows.Automation.TogglePattern], [System.Windows.Automation.ExpandCollapsePattern])) {
        $o = Get-Pattern $n $p; if (-not $o) { continue }
        if ($p -eq [System.Windows.Automation.InvokePattern]) { $o.Invoke() } elseif ($p -eq [System.Windows.Automation.TogglePattern]) { $o.Toggle() }
        elseif ($o.Current.ExpandCollapseState -eq "Collapsed") { $o.Expand() } else { $o.Collapse() }
        Start-Sleep -Milliseconds 600; return
    }
    throw "cannot press $($n.Current.Name)"
}
# The Windows file dialog: type the path in "File name" (id 1148), then press Open (id 1).
function Choose-File([string]$Path) {
    $isDialog = [System.Windows.Automation.PropertyCondition]::new($A::ClassNameProperty, "#32770")
    $end = (Get-Date).AddSeconds(20)
    do { Start-Sleep -Milliseconds 400; $d = (Get-Root).FindFirst($Down, $isDialog) } while (-not $d -and (Get-Date) -lt $end)
    if (-not $d) { throw "the file dialog never opened" }
    $byId = { param($id, $type) [System.Windows.Automation.AndCondition]::new(
        [System.Windows.Automation.PropertyCondition]::new($A::AutomationIdProperty, $id),
        [System.Windows.Automation.PropertyCondition]::new($A::ControlTypeProperty, $type)) }
    $box = $d.FindFirst($Down, (& $byId "1148" $T::Edit)); $open = $d.FindFirst($Down, (& $byId "1" $T::Button))
    if (-not $open) { $open = $d.FindFirst($Down, (& $byId "1" $T::SplitButton)) }
    if (-not $box -or -not $open) { throw "the file dialog has no name box or Open button" }
    (Get-Pattern $box ([System.Windows.Automation.ValuePattern])).SetValue($Path); Start-Sleep -Milliseconds 300
    (Get-Pattern $open ([System.Windows.Automation.InvokePattern])).Invoke(); Start-Sleep 1
}
function Quote([string]$s) { if ($s -notmatch '[\s"]') { return $s }; return '"' + ($s -replace '(\\*)"', '$1$1\"' -replace '(\\+)$', '$1$1') + '"' }

$list = Get-Content (Join-Path $PSScriptRoot "pictures.json") -Raw -Encoding UTF8 | ConvertFrom-Json
$pick = @($Only -split "," | Where-Object { $_ })
$bad = @()
$env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS = "--force-renderer-accessibility"
foreach ($s in $list.sessions) {
    if ($pick.Count -and $s.name -notin $pick) { continue }
    if ($s.on -and "windows" -notin @($s.on)) { continue }
    if ($NoModel -and $s.model) { Write-Output "skipped $($s.name): needs a chat model"; continue }
    $chatHome = Join-Path $env:TEMP ("guide-" + $s.name + "-" + [guid]::NewGuid().ToString("N").Substring(0, 6))
    $argv = @("--chat-home", $chatHome, "--theme", "light") + @($s.args | Where-Object { $_ })
    $script:app = Start-Process -FilePath $Exe -WorkingDirectory (Split-Path $Exe) -ArgumentList (($argv | ForEach-Object { Quote $_ }) -join " ") -PassThru
    try {
        [void](Wait-Named "New Chat" $true 90)
        [void][Win]::MoveWindow($script:app.MainWindowHandle, 20, 20, 1180, 760, $true); Start-Sleep 1
        foreach ($step in $s.steps) {
            if ($step.on -and $step.on -ne "windows") { continue }
            $limit = if ($step.timeout) { $step.timeout } else { 40 }
            if ($step.click) { Press-Named (Wait-Named $step.click $true $limit -Enabled) }
            elseif ($step.type) {
                $n = Wait-Named $step.type[0] $true $limit -Enabled
                try { $n.SetFocus() } catch {}
                (Get-Pattern $n ([System.Windows.Automation.ValuePattern])).SetValue($step.type[1]); Start-Sleep -Milliseconds 400
            }
            elseif ($step.wait) { [void](Wait-Named $step.wait $false $limit) }
            elseif ($step.enabled) { [void](Wait-Named $step.enabled $true $limit -Enabled) }
            elseif ($step.gone) {
                $end = (Get-Date).AddSeconds($limit)
                while (Find-Named $step.gone $false) { if ((Get-Date) -gt $end) { throw "still showing $($step.gone)" }; Start-Sleep -Milliseconds 500 }
            }
            elseif ($step.show) { Show-Named (Wait-Named $step.show $false $limit) }
            elseif ($step.choose) { Choose-File ($step.choose.Replace("{files}", $Files).Replace("/", "\")) }
            elseif ($step.pause) { Start-Sleep -Seconds $step.pause }
            elseif ($step.shot) {
                Start-Sleep -Milliseconds 500
                $h = $script:app.MainWindowHandle; $f = [Win]::Frame($h); $marks = @()
                foreach ($m in @($step.mark | Where-Object { $_ })) {
                    $n = Find-Named $m $true; if (-not $n) { $n = Find-Named $m $false }
                    if (-not $n) { throw "$($step.shot): cannot mark $m" }
                    $r = $n.Current.BoundingRectangle
                    if ($n.Current.IsOffscreen -or $r.IsEmpty) { throw "$($step.shot): $m is not on screen" }
                    $marks += [ordered]@{ name = $m; x = ($r.X - $f.X) / $f.Width; y = ($r.Y - $f.Y) / $f.Height; w = $r.Width / $f.Width; h = $r.Height / $f.Height }
                }
                [Win]::Shoot($h, (Join-Path $Out "$($step.shot).png"))
                $json = [ordered]@{ id = $step.shot; platform = "windows"; marks = @($marks) } | ConvertTo-Json -Depth 4
                [IO.File]::WriteAllText((Join-Path $Out "$($step.shot).json"), $json)   # no byte-order mark
                Write-Output "took $($step.shot)"
            }
            else { throw "unknown step in $($s.name)" }
        }
    } catch {
        $bad += $s.name; Write-Output "FAILED $($s.name): $($_.Exception.Message)"
        # What was on screen when it stopped. This computer is disposable and the chat home is new, so nothing is private.
        try { [Win]::Shoot($script:app.MainWindowHandle, (Join-Path $Out "failed-$($s.name).png"))
            $seen = (Get-Root).FindAll($Down, [System.Windows.Automation.Condition]::TrueCondition) | ForEach-Object { "$($_.Current.ControlType.ProgrammaticName) $($_.Current.IsEnabled) $($_.Current.Name)" }
            [IO.File]::WriteAllLines((Join-Path $Out "failed-$($s.name).txt"), [string[]]@($seen)) } catch {}
    } finally {
        $script:app.Refresh()
        if (-not $script:app.HasExited) { [void]$script:app.CloseMainWindow(); if (-not $script:app.WaitForExit(15000)) { $script:app.Kill() } }
    }
}
if ($Signed -and (-not $pick.Count -or "signature" -in $pick)) {
    # The Properties window belongs to this process, so it is found by its title rather than through the app.
    try {
        $item = (New-Object -ComObject Shell.Application).Namespace((Split-Path $Signed)).ParseName((Split-Path $Signed -Leaf))
        $item.InvokeVerb("Properties")
        $end = (Get-Date).AddSeconds(30); $tab = $null
        $isTab = [System.Windows.Automation.PropertyCondition]::new($A::NameProperty, "Digital Signatures")
        do { Start-Sleep -Milliseconds 500
            $d = $A::RootElement.FindAll([System.Windows.Automation.TreeScope]::Children, [System.Windows.Automation.Condition]::TrueCondition) |
                Where-Object { $_.Current.ClassName -eq "#32770" -and $_.Current.Name -like "*Properties" } | Select-Object -First 1
            if ($d) { $tab = $d.FindFirst($Down, $isTab) }
        } while (-not $tab -and (Get-Date) -lt $end)
        if (-not $tab) { throw "the Digital Signatures tab never appeared" }
        (Get-Pattern $tab ([System.Windows.Automation.SelectionItemPattern])).Select(); Start-Sleep 2
        $signer = $d.FindAll($Down, [System.Windows.Automation.Condition]::TrueCondition) | Where-Object { $_.Current.Name -like "LEANCODE*" } | Select-Object -First 1
        if (-not $signer) { throw "the signer is not LEANCODE" }
        [Win]::Shoot([IntPtr]$d.Current.NativeWindowHandle, (Join-Path $Out "win-signature.png"))
        [IO.File]::WriteAllText((Join-Path $Out "win-signature.json"), '{"id":"win-signature","platform":"windows","marks":[]}')
        Write-Output "took win-signature"
    } catch { $bad += "signature"; Write-Output "FAILED signature: $($_.Exception.Message)" }
}
if ($bad.Count) { Write-Output "sessions that failed: $($bad -join ', ')"; exit 1 }
Write-Output "all pictures taken"
