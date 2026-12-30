# Stage Google's MCP Database Toolbox, and its licence, for the Windows installer.
#
#   pwsh scripts/ci/fetch-toolbox.ps1
#
# Called by src-tauri/build.rs in the compile step, before any signing credential exists. Nothing is
# staged unless the SHA-256 equals scripts/ci/toolbox.pin.json. The release job then signs the file;
# scripts/sign-windows.mjs checks the hash again and signs no other file of this name.
param(
    [string]$PinFile = (Join-Path $PSScriptRoot "toolbox.pin.json"),
    [string]$OutDir = (Join-Path $PSScriptRoot "../../src-tauri/binaries"),
    [string]$ExpectedSubject = "LEANCODE, INC."
)
$ErrorActionPreference = "Stop"
$ProgressPreference = "SilentlyContinue"   # the progress bar makes Invoke-WebRequest ~50x slower

$pin = Get-Content -LiteralPath $PinFile -Raw | ConvertFrom-Json
if ($pin.sha256 -notmatch '^[0-9a-f]{64}$') { throw "sha256 in $PinFile is not a SHA-256" }
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
Copy-Item -LiteralPath (Join-Path $PSScriptRoot "toolbox-LICENSE.txt") -Destination $OutDir -Force
$dest = Join-Path $OutDir "toolbox.exe"

if (Test-Path -LiteralPath $dest) {
    if ((Get-FileHash -LiteralPath $dest -Algorithm SHA256).Hash -ieq $pin.sha256) {
        Write-Host "toolbox.exe already staged (hash matches the pin)"; return
    }
    # The release job compiles again after signing, and signing changes the hash.
    if (Get-Command Get-AuthenticodeSignature -ErrorAction SilentlyContinue) {
        $sig = Get-AuthenticodeSignature -LiteralPath $dest
        if ($sig.Status -eq "Valid" -and "$($sig.SignerCertificate.Subject)".Contains($ExpectedSubject)) {
            Write-Host "toolbox.exe already staged and signed by us"; return
        }
    }
    Write-Host "the staged toolbox.exe is not the pinned one; downloading it again"
}

$tmp = Join-Path ([IO.Path]::GetTempPath()) ("toolbox-" + [guid]::NewGuid().ToString("N") + ".exe")
try {
    for ($i = 1; $i -le 4; $i++) {
        try { Invoke-WebRequest -UseBasicParsing -Uri $pin.url -OutFile $tmp; break }
        catch { if ($i -eq 4) { throw }; Write-Host "download failed ($($_.Exception.Message)); retry $i"; Start-Sleep -Seconds (5 * $i) }
    }
    $hash = (Get-FileHash -LiteralPath $tmp -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($hash -ne $pin.sha256) { throw "SHA-256 of the download ($hash) does not match the pin ($($pin.sha256)); nothing was staged" }
    Move-Item -LiteralPath $tmp -Destination $dest -Force
    Write-Host "staged toolbox.exe $($pin.version) (sha256 $hash)"
}
finally {
    if (Test-Path -LiteralPath $tmp) { Remove-Item -LiteralPath $tmp -Force -ErrorAction SilentlyContinue }
}
