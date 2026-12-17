param([Parameter(Mandatory)][int]$AppProcessId)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName UIAutomationClient
Add-Type -AssemblyName UIAutomationTypes
$process = Get-Process -Id $AppProcessId
if ($process.ProcessName -ne 'plugable-chat') { throw 'Expected an isolated Plugable Chat test process' }

function Find-ChatButton([string]$Label) {
    $deadline = [DateTime]::UtcNow.AddSeconds(40)
    $condition = [System.Windows.Automation.AndCondition]::new(
        [System.Windows.Automation.PropertyCondition]::new([System.Windows.Automation.AutomationElement]::NameProperty, $Label),
        [System.Windows.Automation.PropertyCondition]::new([System.Windows.Automation.AutomationElement]::ControlTypeProperty, [System.Windows.Automation.ControlType]::Button)
    )
    do {
        $process.Refresh()
        if ($process.HasExited) { throw 'The test application exited' }
        if ($process.MainWindowHandle -ne [IntPtr]::Zero) {
            $root = [System.Windows.Automation.AutomationElement]::FromHandle($process.MainWindowHandle)
            $button = $root.FindFirst([System.Windows.Automation.TreeScope]::Descendants, $condition)
            if ($button) { return $button }
        }
        Start-Sleep -Milliseconds 250
    } while ([DateTime]::UtcNow -lt $deadline)
    throw "Missing accessible button $Label"
}

$source = Find-ChatButton 'Sources'
$source.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern).Invoke()
$null = Find-ChatButton 'Import JSON'
$null = Find-ChatButton 'Open SQLite file'
Write-Output 'Sources navigation passed'
