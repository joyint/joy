# Copyright (c) 2026 Joydev GmbH (joydev.com)
# SPDX-License-Identifier: MIT
#
# The end-to-end test of the Windows installer: what a customer does, done
# here. The script is fetched the way the website serves it and piped into
# Invoke-Expression (`irm get.joyint.com/joy.ps1 | iex`) in a PowerShell of
# its own, it installs the real latest release, and the installed joy has
# to answer. It runs once in every PowerShell the machine has: Windows
# PowerShell 5.1, which every Windows ships and most customers paste into,
# and PowerShell 7.
#
#   pwsh -NoProfile -File tests/end-to-end/install/check.ps1 [script]
#
# `script` is a URL (default: the published one) or the path of a local
# copy, for a change to the installer before it is served.
#
# The install stays in a sandbox where the installer lets it: INSTALL_DIR
# for the binaries, LOCALAPPDATA for the receipt. The User PATH is written
# to the registry by the installer; this test reads it, then puts the
# value back that it found. Needs the network; fails without it.

param([string]$Script = 'https://get.joyint.com/joy.ps1')

$ErrorActionPreference = 'Stop'
$failures = @()

function Check($name, [scriptblock]$body) {
    try {
        & $body
        Write-Host "  ok   $name"
    }
    catch {
        Write-Host "  FAIL $name : $($_.Exception.Message)"
        $script:failures += $name
    }
}

if (-not $IsWindows -and $PSVersionTable.PSEdition -eq 'Core') {
    Write-Host '  the PowerShell installer is the Windows one; run this on Windows'
    exit 1
}

$isFile = Test-Path -LiteralPath $Script -PathType Leaf
$text = if ($isFile) { Get-Content -Raw -LiteralPath $Script } else { Invoke-RestMethod -Uri $Script }

Write-Host ''
Write-Host "  installer (PowerShell): $Script"
Write-Host ''

# -- what can be seen without running it -------------------------------

Check 'the installer parses' {
    $errs = $null
    [System.Management.Automation.Language.Parser]::ParseInput($text, [ref]$null, [ref]$errs) | Out-Null
    if ($errs.Count) { throw "$($errs[0].Message) (line $($errs[0].Extent.StartLineNumber))" }
}

# `Ok (if ...)` is not a syntax error: the parentheses open a command
# context, so PowerShell reads `if` as a command name and only fails when
# the line runs (JISITE-004F-6F). A statement used as a command is always
# this mistake.
Check 'the installer uses no statement as a command' {
    $keywords = 'if', 'else', 'elseif', 'for', 'foreach', 'while', 'do', 'switch', 'try', 'catch', 'finally'
    $errs = $null
    $ast = [System.Management.Automation.Language.Parser]::ParseInput($text, [ref]$null, [ref]$errs)
    $bad = $ast.FindAll({
            param($node)
            $node -is [System.Management.Automation.Language.CommandAst] -and
            $node.GetCommandName() -and
            ($keywords -contains $node.GetCommandName().ToLower())
        }, $true) | Select-Object -First 1
    if ($bad) { throw "line $($bad.Extent.StartLineNumber): '$($bad.GetCommandName())' is used as a command" }
}

# A bare `joy` is resolved across the whole PATH, and Windows finds
# System32\joy.cpl (Game Controllers) first (JOY-01C3-90).
Check 'the installer never invokes the bare command name' {
    foreach ($pattern in @('&\s+\$Product\b', 'Get-Command\s+\$Product\b')) {
        if ($text -match $pattern) { throw "uses the bare `$Product ($pattern)" }
    }
}

# -- the install, as a customer runs it --------------------------------

$shells = @()
if (Get-Command powershell.exe -ErrorAction SilentlyContinue) { $shells += 'powershell.exe' }
if (Get-Command pwsh.exe -ErrorAction SilentlyContinue) { $shells += 'pwsh.exe' }
if (-not $shells) { $shells += 'pwsh' }

# One run of the installer in its own PowerShell, bounded so a run that
# waits for something nobody answers fails instead of holding the job.
function Install-AsCustomer($shell, $sandbox) {
    $fetch = if ($isFile) { "Get-Content -Raw -LiteralPath '$Script'" } else { "Invoke-RestMethod -Uri '$Script'" }
    $command = "$fetch | Invoke-Expression"
    $saved = @{ INSTALL_DIR = $env:INSTALL_DIR; LOCALAPPDATA = $env:LOCALAPPDATA }
    $env:INSTALL_DIR = Join-Path $sandbox 'bin'
    $env:LOCALAPPDATA = Join-Path $sandbox 'localappdata'
    New-Item -ItemType Directory -Force -Path $env:LOCALAPPDATA | Out-Null
    $stdin = Join-Path $sandbox 'stdin.txt'
    Set-Content -LiteralPath $stdin -Value '' -NoNewline
    try {
        $process = Start-Process -FilePath $shell -PassThru -NoNewWindow `
            -ArgumentList @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-Command', $command) `
            -RedirectStandardInput $stdin `
            -RedirectStandardOutput (Join-Path $sandbox 'out.txt') `
            -RedirectStandardError (Join-Path $sandbox 'err.txt')
        if (-not $process.WaitForExit(600000)) {
            $process.Kill()
            throw "the installer did not finish within 10 minutes"
        }
        if ($process.ExitCode -ne 0) {
            $said = (Get-Content -Raw (Join-Path $sandbox 'out.txt')) + (Get-Content -Raw (Join-Path $sandbox 'err.txt'))
            throw "the installer exited $($process.ExitCode): $said"
        }
    }
    finally {
        $env:INSTALL_DIR = $saved.INSTALL_DIR
        $env:LOCALAPPDATA = $saved.LOCALAPPDATA
    }
}

$userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
try {
    foreach ($shell in $shells) {
        $sandbox = (New-Item -ItemType Directory -Path (Join-Path ([System.IO.Path]::GetTempPath()) ([guid]::NewGuid().Guid))).FullName
        $bin = Join-Path $sandbox 'bin'
        $receipt = Join-Path $sandbox 'localappdata\joy-cli\joy-cli-receipt.json'
        $pin = Join-Path $sandbox 'share\joy\host-keys.json'
        try {
            $installed = $true
            Check "$shell installs the latest release and joy answers" {
                try { Install-AsCustomer $shell $sandbox } catch { $script:installed = $false; throw }
                $joy = Join-Path $bin 'joy.exe'
                if (-not (Test-Path -LiteralPath $joy)) { $script:installed = $false; throw "no $joy" }
                $version = & $joy --version
                if ($LASTEXITCODE -ne 0 -or $version -notmatch '^joy \d') { throw "joy.exe --version answered '$version'" }
            }
            if (-not $installed) { continue }

            Check "${shell}: the connector is installed beside joy and answers its handshake" {
                $forge = Join-Path $bin 'joy-forge.exe'
                if (-not (Test-Path -LiteralPath $forge)) { throw "no $forge" }
                & $forge version | Out-Null
                if ($LASTEXITCODE -ne 0) { throw "joy-forge.exe version exited $LASTEXITCODE" }
            }

            Check "${shell}: the receipt is JSON and names every installed file" {
                if (-not (Test-Path -LiteralPath $receipt)) { throw "no receipt at $receipt" }
                $parsed = Get-Content -Raw -LiteralPath $receipt | ConvertFrom-Json
                $claimed = @($parsed.joy.files)
                foreach ($file in $claimed) {
                    if (-not (Test-Path -LiteralPath $file)) { throw "claimed but absent: $file" }
                }
                $onDisk = @(Get-ChildItem -LiteralPath $bin, (Join-Path $sandbox 'share') -Recurse -File -ErrorAction SilentlyContinue |
                    ForEach-Object { $_.FullName })
                foreach ($file in $onDisk) {
                    if ($claimed -notcontains $file) { throw "installed but unclaimed: $file" }
                }
                foreach ($name in @($parsed.binaries)) {
                    $path = Join-Path $bin "$name.exe"
                    if (-not (Test-Path -LiteralPath $path)) { throw "the receipt claims $name, which is not in the install directory" }
                    if ($claimed -notcontains $path) { throw "the receipt claims $name, which joy.files does not name" }
                }
            }

            Check "${shell}: the pin file is in <prefix>\share\joy and not beside joy" {
                if (Test-Path -LiteralPath (Join-Path $bin 'host-keys.json')) { throw 'host-keys.json sits in the install directory' }
                if (-not (Test-Path -LiteralPath $pin)) { throw "no $pin" }
            }

            Check "${shell}: a second run replaces the pin file" {
                Set-Content -LiteralPath $pin -Value 'replaced'
                Install-AsCustomer $shell $sandbox
                if ((Get-Content -Raw -LiteralPath $pin).Trim() -eq 'replaced') { throw "$pin still holds the overwritten content" }
            }

            Check "${shell}: the User PATH names the install directory" {
                $now = [Environment]::GetEnvironmentVariable('Path', 'User')
                if (($now -split ';') -notcontains $bin) { throw "the User PATH does not name $bin" }
            }
        }
        finally {
            [Environment]::SetEnvironmentVariable('Path', $userPath, 'User')
            Remove-Item -Recurse -Force $sandbox -ErrorAction SilentlyContinue
        }
    }
}
finally {
    [Environment]::SetEnvironmentVariable('Path', $userPath, 'User')
}

Write-Host ''
if ($failures.Count) {
    Write-Host "  $($failures.Count) check(s) failed: $($failures -join ', ')"
    Write-Host ''
    exit 1
}
Write-Host '  all installer checks passed'
Write-Host ''
