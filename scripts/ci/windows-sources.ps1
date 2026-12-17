param([Parameter(Mandatory)][int]$AppProcessId)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName UIAutomationClient
Add-Type -AssemblyName UIAutomationTypes
$process = Get-Process -Id $AppProcessId
if ($process.ProcessName -ne 'plugable-chat') { throw 'Expected an isolated Plugable Chat test process' }

function Find-ChatElement([string]$Label, [System.Windows.Automation.ControlType]$Kind = [System.Windows.Automation.ControlType]::Button) {
    $deadline = [DateTime]::UtcNow.AddSeconds(40)
    $condition = [System.Windows.Automation.AndCondition]::new(
        [System.Windows.Automation.PropertyCondition]::new([System.Windows.Automation.AutomationElement]::NameProperty, $Label),
        [System.Windows.Automation.PropertyCondition]::new([System.Windows.Automation.AutomationElement]::ControlTypeProperty, $Kind)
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
    throw "Missing accessible $($Kind.ProgrammaticName) named $Label"
}

$source = Find-ChatElement 'Sources'
$source.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern).Invoke()
$null = Find-ChatElement 'Import JSON'
$null = Find-ChatElement 'Open SQLite file'
Write-Output 'Sources navigation passed'

function Set-ChatField([string]$Label, [string]$Value) {
    $field = Find-ChatElement $Label ([System.Windows.Automation.ControlType]::Edit)
    $pattern = $field.GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern)
    $pattern.SetValue($Value)
}

function Invoke-ChatButton([string]$Label) {
    $button = Find-ChatElement $Label
    $button.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern).Invoke()
}

# Validate before discovery so this isolated test never sends a request to a real server.
Set-ChatField 'Connection name' 'Fixture books'
Set-ChatField 'MCP server URL' 'missing-scheme'
Invoke-ChatButton 'Review connection'
$null = Find-ChatElement 'Enter a complete server URL.' ([System.Windows.Automation.ControlType]::Text)
$name = Find-ChatElement 'Connection name' ([System.Windows.Automation.ControlType]::Edit)
if ($name.GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern).Current.Value -ne 'Fixture books') {
    throw 'Failed validation lost the connection name'
}
Set-ChatField 'MCP server URL' 'https://books.example.test/mcp'
Invoke-ChatButton 'Review connection'
$null = Find-ChatElement 'Find browser sign-in'
$null = Find-ChatElement 'Test connection'
Invoke-ChatButton 'Edit'
$url = Find-ChatElement 'MCP server URL' ([System.Windows.Automation.ControlType]::Edit)
if ($url.GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern).Current.Value -ne 'https://books.example.test/mcp') {
    throw 'Editing lost the corrected server URL'
}
Write-Output 'MCP-02 invalid URL recovery and sign-in entry passed'
