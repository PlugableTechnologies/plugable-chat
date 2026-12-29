# Pure helpers shared by the clean-host scripts (fetch-vcredist.ps1, faults.ps1,
# verify-installers.ps1). Nothing here touches the registry, services or the network, so
# scripts/ci/clean-host.tests.ps1 can run them on macOS and Linux as well as Windows.
Set-StrictMode -Version Latest

# Status values the app writes in PLUGABLE_CHAT_TEST_STATE lines
# ({ts, phase, status, detail}). One place to change if the backend settles on other words.
$script:OkStatuses = @("ok", "done", "success", "ready")
$script:ErrorStatuses = @("error", "failed", "fail")
$script:Phases = @("ep-registration", "embedding", "model-download", "toolbox", "ready", "error")

function Test-Sha256Hex {
    param([string]$Value)
    return [bool]($Value -match '^[0-9a-fA-F]{64}$')
}

# Returns @{ Ok; Reason; Pin } so callers can print one clear sentence. Ok means the pin is a
# real, reviewed hash. A placeholder (the shipped TODO) is NOT ok on purpose.
function Test-VcRedistPin {
    param([Parameter(Mandatory)][string]$PinFile)
    if (-not (Test-Path -LiteralPath $PinFile)) { return @{ Ok = $false; Reason = "pin file $PinFile not found"; Pin = $null } }
    try { $pin = Get-Content -LiteralPath $PinFile -Raw | ConvertFrom-Json } catch { return @{ Ok = $false; Reason = "pin file is not valid JSON: $($_.Exception.Message)"; Pin = $null } }
    foreach ($f in "url", "sha256", "minBld", "signerContains") {
        if (-not ($pin.PSObject.Properties.Name -contains $f)) { return @{ Ok = $false; Reason = "pin file lacks '$f'"; Pin = $pin } }
    }
    if (-not (Test-Sha256Hex $pin.sha256)) {
        return @{ Ok = $false; Reason = "sha256 in the pin is not set ('$($pin.sha256)'); review a download and run fetch-vcredist.ps1 -UpdatePin"; Pin = $pin }
    }
    if ($pin.minBld -isnot [int] -and $pin.minBld -isnot [long]) { return @{ Ok = $false; Reason = "minBld must be a number"; Pin = $pin } }
    return @{ Ok = $true; Reason = ""; Pin = $pin }
}

# The Authenticode subject of the redistributable must name Microsoft. Pure string logic;
# the actual signature validity check (Get-AuthenticodeSignature) stays in the Windows scripts.
function Test-SignerSubject {
    param([string]$Subject, [Parameter(Mandatory)][string]$Contains)
    if ([string]::IsNullOrEmpty($Subject)) { return $false }
    return $Subject.IndexOf($Contains, [StringComparison]::OrdinalIgnoreCase) -ge 0
}

# Reads "!define PC_VCREDIST_MIN_BLD 33135" from the NSIS hook file.
function Get-NshMinBld {
    param([Parameter(Mandatory)][string]$HookFile)
    $m = Select-String -LiteralPath $HookFile -Pattern '^\s*!define\s+PC_VCREDIST_MIN_BLD\s+(\d+)' | Select-Object -First 1
    if (-not $m) { return $null }
    return [int]$m.Matches[0].Groups[1].Value
}

# --- state file (JSON lines written by the app under PLUGABLE_CHAT_TEST_STATE) ---------------
function Read-StateFile {
    param([Parameter(Mandatory)][string]$Path)
    $records = New-Object System.Collections.ArrayList
    if (-not (Test-Path -LiteralPath $Path)) { return , @() }
    foreach ($line in (Get-Content -LiteralPath $Path)) {
        if ([string]::IsNullOrWhiteSpace($line)) { continue }
        try { [void]$records.Add(($line | ConvertFrom-Json)) } catch { [void]$records.Add([pscustomobject]@{ ts = $null; phase = "unparseable"; status = "error"; detail = $line }) }
    }
    return , @($records.ToArray())
}

function Get-LastPhase {
    param($Records, [Parameter(Mandatory)][string]$Phase)
    $hits = @($Records | Where-Object { $_.phase -eq $Phase })
    if ($hits.Count -eq 0) { return $null }
    return $hits[-1]
}

function Test-StatusOk { param($Record) return ($null -ne $Record) -and ($script:OkStatuses -contains ([string]$Record.status).ToLowerInvariant()) }
function Test-StatusError { param($Record) return ($null -ne $Record) -and ($script:ErrorStatuses -contains ([string]$Record.status).ToLowerInvariant()) }

# Each assertion returns a list of failure sentences; an empty list means pass. Scenarios
# concatenate them so one run reports every broken expectation, not just the first.
function Assert-PhaseOk {
    param($Records, [string]$Phase)
    $r = Get-LastPhase $Records $Phase
    if ($null -eq $r) { return @("phase '$Phase' never reported") }
    if (-not (Test-StatusOk $r)) { return @("phase '$Phase' ended with status '$($r.status)': $($r.detail)") }
    return @()
}

# The app reads database tables at launch and says which sources it read and which it could not.
function Assert-DatabaseRead {
    param($Records, [string]$Source, [int]$Tables, [string]$NotRead = "")
    $f = @(Assert-PhaseOk $Records "database")
    if ($f.Count) { return $f }
    $detail = [string](Get-LastPhase $Records "database").detail
    if (-not $detail.Contains("$Source ($Tables tables)")) { $f += "'$Source' was not read with $Tables tables: $detail" }
    if ($NotRead -and $detail -notmatch ("not read: .*" + [regex]::Escape($NotRead))) { $f += "the broken source '$NotRead' was not named: $detail" }
    return $f
}

function Assert-PhaseError {
    param($Records, [string]$Phase, [string]$DetailPattern = "")
    $r = Get-LastPhase $Records $Phase
    if ($null -eq $r) { return @("phase '$Phase' never reported (expected an explicit error)") }
    if (-not (Test-StatusError $r)) { return @("phase '$Phase' ended with status '$($r.status)', expected an error") }
    if ([string]::IsNullOrWhiteSpace([string]$r.detail)) { return @("phase '$Phase' reported an error with no detail") }
    if ($DetailPattern -and ([string]$r.detail -notmatch $DetailPattern)) { return @("phase '$Phase' error detail '$($r.detail)' does not match /$DetailPattern/") }
    return @()
}

# The app must finish: either 'ready' (ok) or a terminal 'error' record. A silent hang is a failure.
function Assert-Terminal {
    param($Records)
    $ready = Get-LastPhase $Records "ready"
    $err = Get-LastPhase $Records "error"
    if ((Test-StatusOk $ready) -or ($null -ne $err) -or (Test-StatusError $ready)) { return @() }
    return @("the app reached neither 'ready' nor 'error' (hung or crashed without reporting)")
}

# Truthfulness rule for issue #1: a phase may be ok or error but never ok while the artefact it
# claims is missing (the green checkmark on a failed embedding model).
function Assert-EmbeddingTruthful {
    param($Records, [int]$ModelFileCount)
    $e = Get-LastPhase $Records "embedding"
    if ($null -eq $e) { return @("phase 'embedding' never reported") }
    if ((Test-StatusOk $e) -and $ModelFileCount -lt 1) { return @("embedding reported ok but no model files exist in the cache (green check on a failure)") }
    if ((Test-StatusError $e) -and [string]::IsNullOrWhiteSpace([string]$e.detail)) { return @("embedding error has no detail") }
    if (-not (Test-StatusOk $e) -and -not (Test-StatusError $e)) {
        # The app keeps retrying in the background after an error, so the last record can be a fresh
        # attempt. That is fine when an earlier attempt reported an error with a cause (the user was told).
        $failed = @($Records | Where-Object { $_.phase -eq "embedding" -and (Test-StatusError $_) -and -not [string]::IsNullOrWhiteSpace([string]$_.detail) })
        if ($failed.Count -gt 0) { return @() }
        return @("embedding ended in non-terminal status '$($e.status)'")
    }
    return @()
}

function Wait-Until {
    param([Parameter(Mandatory)][scriptblock]$Condition, [int]$TimeoutSec = 60, [double]$PollSec = 1)
    $sw = [Diagnostics.Stopwatch]::StartNew()
    while ($sw.Elapsed.TotalSeconds -lt $TimeoutSec) {
        if (& $Condition) { return $true }
        Start-Sleep -Milliseconds ([int]($PollSec * 1000))
    }
    return [bool](& $Condition)
}

# A fresh Foundry writer registers its own CUDA provider after the main process is ready.
# Only increasing percentages buy more startup time, never repeated heartbeat messages.
function Update-WriterDeadline($Clock, [string[]]$Lines, [int]$Elapsed) {
    foreach ($line in $Lines) {
        if ($line -match '\[gpu\] still registering providers after \d+s \(latest: CUDAExecutionProvider (\d+)%') {
            $percent = [int]$Matches[1]
            if ($percent -gt $Clock.Percent -and $percent -le 100 -and $Elapsed -lt $Clock.Deadline) {
                $Clock.Percent = $percent
                $Clock.Deadline = [Math]::Min(600, $Elapsed + 180)
            }
        }
    }
}

function Wait-WriterToken($App) {
    $log = Join-Path $App.Home 'config\logs\plugable-chat.log'
    $offset = @(Get-Content -LiteralPath $log -ErrorAction SilentlyContinue).Count
    $clock = @{ Deadline = 180; Percent = 0 }
    $timer = [Diagnostics.Stopwatch]::StartNew()
    while ($timer.Elapsed.TotalSeconds -lt $clock.Deadline) {
        if ($App.Process.HasExited) { return $false }
        if (Select-String -LiteralPath $App.Out -SimpleMatch 'First token received!' -Quiet) { return $true }
        $lines = @(Get-Content -LiteralPath $log -ErrorAction SilentlyContinue)
        if ($lines.Count -gt $offset) {
            Update-WriterDeadline $clock ($lines | Select-Object -Skip $offset) ([int][Math]::Floor($timer.Elapsed.TotalSeconds))
            $offset = $lines.Count
        }
        Start-Sleep -Seconds 1
    }
    return $false
}

# --- hosts-file blocks ------------------------------------------------------------------------
# Hugging Face serves large files from these two Xet hosts (cdn-lfs.huggingface.co is gone). Blocking only
# them leaves huggingface.co (the file list, small files) reachable, which is the field failure: the list
# loads, the big file does not.
function Get-XetHosts { return @("cas-bridge.xethub.hf.co", "transfer.xethub.hf.co") }

function New-HostsBlockLines {
    param([Parameter(Mandatory)][string[]]$Hosts)
    return @($Hosts | ForEach-Object { "127.0.0.1 $_" })
}

# --- turn records (--reply-file, one JSON line per finished turn) -----------------------------
function Read-ReplyRecords {
    param([Parameter(Mandatory)][string]$Path)
    if (-not (Test-Path -LiteralPath $Path)) { return , @() }
    $out = New-Object System.Collections.ArrayList
    foreach ($line in (Get-Content -LiteralPath $Path)) {
        if ([string]::IsNullOrWhiteSpace($line)) { continue }
        try { [void]$out.Add(($line | ConvertFrom-Json)) } catch { [void]$out.Add([pscustomobject]@{ prompt_index = -1; outcome = "unparseable"; detail = $line; reply = ""; tool_calls = @() }) }
    }
    return , @($out.ToArray())
}

# The turn that was running when the network dropped must end as a clean failure of its own kind: an
# "error" record whose detail names the drop, with no made-up reply.
function Assert-TurnStoppedByNetworkDrop {
    param($Records, [int]$Index)
    $r = @($Records | Where-Object { $_.prompt_index -eq $Index }) | Select-Object -First 1
    if ($null -eq $r) { return @("no turn record for prompt $Index (the app died or hung instead of ending the turn)") }
    $f = @()
    if ($r.outcome -ne "error") { $f += "prompt $Index ended '$($r.outcome)', expected a clean 'error'" }
    elseif (([string]$r.detail) -notmatch "^network_dropped") { $f += "prompt $Index failed, but not as a network drop: '$($r.detail)'" }
    return $f
}

function Assert-TurnOk {
    param($Records, [int]$Index)
    $r = @($Records | Where-Object { $_.prompt_index -eq $Index }) | Select-Object -First 1
    if ($null -eq $r) { return @("no turn record for prompt $Index") }
    if ($r.outcome -ne "ok") { return @("prompt $Index ended '$($r.outcome)' ($($r.detail)), expected 'ok'") }
    if ([string]::IsNullOrWhiteSpace([string]$r.reply)) { return @("prompt $Index was 'ok' with an empty reply") }
    return @()
}

# A tool call the drop cut short is still in the record, as an error that says it was interrupted.
function Assert-ToolCallInterrupted {
    param($Records, [int]$Index)
    $r = @($Records | Where-Object { $_.prompt_index -eq $Index }) | Select-Object -First 1
    if ($null -eq $r) { return @("no turn record for prompt $Index") }
    $calls = @($r.tool_calls)
    if ($calls.Count -eq 0) { return @("prompt $Index made no tool call, so nothing was interrupted (the model did not use the tool)") }
    $cut = @($calls | Where-Object { $_.is_error -eq $true -and ([string]$_.result_summary) -match "^Interrupted" })
    if ($cut.Count -eq 0) { return @("no tool call in prompt $Index was recorded as interrupted: " + (($calls | ForEach-Object { "$($_.tool)=$($_.result_summary)" }) -join "; ")) }
    return @()
}

# After a turn that failed (the network was dropped on purpose), the next prompt in the chat must work: a failed
# turn that is followed by another failure, or by nothing when more prompts were due, means the app stayed broken.
# $LastIndexDue is the highest prompt index that should have a record (null: the last record may be a failure).
function Assert-TurnsRecoverAfterFailure {
    param($Records, $LastIndexDue = $null)
    $sorted = @($Records | Sort-Object { [int]$_.prompt_index })
    $out = @()
    for ($i = 0; $i -lt $sorted.Count; $i++) {
        if ($sorted[$i].outcome -eq "ok") { continue }
        $idx = [int]$sorted[$i].prompt_index
        if ($i + 1 -lt $sorted.Count) {
            if ($sorted[$i + 1].outcome -ne "ok") { $out += "prompt $idx failed and so did the next one ($($sorted[$i + 1].outcome)): the app did not recover" }
        }
        elseif ($null -ne $LastIndexDue -and $idx -lt [int]$LastIndexDue) {
            $out += "prompt $idx failed and no later prompt ran, though prompts up to $LastIndexDue were due"
        }
    }
    return $out
}

# --- directory snapshots (nothing may be written under the install dir by running the app) ----
function Get-DirSnapshot {
    param([Parameter(Mandatory)][string]$Path)
    $root = (Resolve-Path -LiteralPath $Path).Path.TrimEnd('\', '/')
    $snap = @{}
    Get-ChildItem -LiteralPath $root -Recurse -File -Force -ErrorAction SilentlyContinue | ForEach-Object {
        $rel = $_.FullName.Substring($root.Length).TrimStart('\', '/').Replace('\', '/')
        $snap[$rel] = "$($_.Length):$($_.LastWriteTimeUtc.Ticks)"
    }
    return $snap
}

function Compare-DirSnapshot {
    param([hashtable]$Before, [hashtable]$After)
    $out = New-Object System.Collections.ArrayList
    foreach ($k in $After.Keys) {
        if (-not $Before.ContainsKey($k)) { [void]$out.Add("added: $k") }
        elseif ($Before[$k] -ne $After[$k]) { [void]$out.Add("modified: $k") }
    }
    foreach ($k in $Before.Keys) { if (-not $After.ContainsKey($k)) { [void]$out.Add("removed: $k") } }
    return , @($out.ToArray() | Sort-Object)
}

# --- JUnit ---------------------------------------------------------------------------------
# Each result: @{ Name; Status = passed|failed|skipped|expected-red; Seconds; Failures = @(); Output }.
# 'expected-red' (the -ExpectFail run observed the failure it should) is a pass in the report;
# the name carries the marker so a reader can tell.
function ConvertTo-XmlText { param([string]$Text) return [System.Security.SecurityElement]::Escape($Text) }

function New-JUnitXml {
    param([Parameter(Mandatory)][string]$SuiteName, [Parameter(Mandatory)]$Results)
    $Results = @($Results)
    $failed = @($Results | Where-Object { $_.Status -eq "failed" }).Count
    $skipped = @($Results | Where-Object { $_.Status -eq "skipped" }).Count
    $time = [math]::Round((($Results | Measure-Object -Property Seconds -Sum).Sum), 1)
    $sb = New-Object System.Text.StringBuilder
    [void]$sb.AppendLine('<?xml version="1.0" encoding="UTF-8"?>')
    [void]$sb.AppendLine(('<testsuites><testsuite name="{0}" tests="{1}" failures="{2}" skipped="{3}" time="{4}">' -f (ConvertTo-XmlText $SuiteName), $Results.Count, $failed, $skipped, $time))
    foreach ($r in $Results) {
        $name = if ($r.Status -eq "expected-red") { "$($r.Name) [expected red observed]" } else { $r.Name }
        [void]$sb.AppendLine(('  <testcase classname="{0}" name="{1}" time="{2}">' -f (ConvertTo-XmlText $SuiteName), (ConvertTo-XmlText $name), [math]::Round([double]$r.Seconds, 1)))
        if ($r.Status -eq "failed") {
            $msg = (@($r.Failures) -join "; ")
            [void]$sb.AppendLine(('    <failure message="{0}">{1}</failure>' -f (ConvertTo-XmlText $msg), (ConvertTo-XmlText $msg)))
        } elseif ($r.Status -eq "skipped") {
            [void]$sb.AppendLine(('    <skipped message="{0}"/>' -f (ConvertTo-XmlText ((@($r.Failures) -join "; ")))))
        }
        if ($r.Output) { [void]$sb.AppendLine(('    <system-out>{0}</system-out>' -f (ConvertTo-XmlText ([string]$r.Output)))) }
        [void]$sb.AppendLine('  </testcase>')
    }
    [void]$sb.AppendLine('</testsuite></testsuites>')
    return $sb.ToString()
}

# Decide a scenario's reported status from its assertion failures and the -ExpectFail switch.
# Against rc9 every scenario must come out red; a scenario that is green there does not discriminate.
function Resolve-ScenarioStatus {
    param([string[]]$Failures, [bool]$ExpectFail)
    $hasFail = @($Failures).Count -gt 0
    if ($ExpectFail) {
        if ($hasFail) { return @{ Status = "expected-red"; Failures = @() } }
        return @{ Status = "failed"; Failures = @("expected this scenario to FAIL on the old build, but every assertion passed: the test does not reproduce the issue") }
    }
    if ($hasFail) { return @{ Status = "failed"; Failures = @($Failures) } }
    return @{ Status = "passed"; Failures = @() }
}

function Test-LateAdapterTransition([string[]]$Assessments, [string]$Marker) {
    $initial = $false
    foreach ($detail in $Assessments) {
        if ($detail -match '^NoHardware\b') { $initial = $true }
        if ($initial -and $detail -match '^(AcceleratedNoModels|Ready)\b') {
            return (Test-Path -LiteralPath $Marker -PathType Leaf)
        }
    }
    if ($initial -and -not (Test-Path -LiteralPath $Marker)) {
        [IO.File]::WriteAllText($Marker, "ready")
    }
    return $false
}

Export-ModuleMember -Function *-*
