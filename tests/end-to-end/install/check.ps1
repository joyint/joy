# Copyright (c) 2026 Joydev GmbH (joydev.com)
# SPDX-License-Identifier: MIT
#
# The end-to-end test of the release installer on Windows: what a customer
# without winget does, done here, once in every PowerShell the machine has
# (Windows PowerShell 5.1, which every Windows ships, and PowerShell 7).
#
#   1. A fresh install: the installer of the latest release in the form
#      the README gives, `<shell> -ExecutionPolicy Bypass -c "irm <url> |
#      iex"` (a Windows default policy `Restricted` refuses the bare
#      `irm | iex`), and the installed joy.exe and joy-forge.exe answer.
#   2. An update: the installer of the release before it the same way,
#      then `joy.exe update --force` from a shell under the machine's own
#      policy, no bypass, after which joy.exe is the latest release and
#      joy-forge.exe is there and answers.
#
#   pwsh -NoProfile -File tests/end-to-end/install/check.ps1
#
# Always joy.exe, never the bare name: in PowerShell a bare `joy` finds
# C:\Windows\System32\joy.cpl first.
#
# The tags come from the GitHub releases API. Each case installs into a
# directory of its own (JOY_CLI_INSTALL_DIR), keeps its receipt there too
# (XDG_CONFIG_HOME, which the installer and `joy update` read before
# LOCALAPPDATA), and leaves the User PATH in the registry alone
# (JOY_CLI_NO_MODIFY_PATH): nothing of the machine changes. Needs the
# network; fails without it.

$ErrorActionPreference = 'Stop'
$Repo = 'joyint/joy'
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

if ($PSVersionTable.PSEdition -eq 'Core' -and -not $IsWindows) {
    Write-Host '  the PowerShell installer is the Windows one; run this on Windows'
    exit 1
}

# The published releases, newest first, without drafts and prereleases
# (the rolling `nightly` is a prerelease). In CI the job token lifts the
# API's rate limit.
[Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
$headers = @{}
if ($env:GITHUB_TOKEN) { $headers['Authorization'] = "Bearer $env:GITHUB_TOKEN" }
$releases = Invoke-RestMethod -Headers $headers -Uri "https://api.github.com/repos/$Repo/releases?per_page=20"
$tags = @($releases | Where-Object { -not $_.draft -and -not $_.prerelease } | ForEach-Object { $_.tag_name })
if ($tags.Count -lt 2) { Write-Host "  the releases API named no latest and previous release: $($tags -join ', ')"; exit 1 }
$latest = $tags[0]
$previous = $tags[1]

$shells = @()
foreach ($candidate in 'powershell.exe', 'pwsh.exe') {
    if (Get-Command $candidate -ErrorAction SilentlyContinue) { $shells += $candidate }
}

Write-Host ''
Write-Host "  release installer (PowerShell): latest $latest, previous $previous, in $($shells -join ' and '), execution policy $(Get-ExecutionPolicy)"
Write-Host ''

# One program run in the sandbox's environment, bounded so a run that
# waits for something nobody answers fails instead of holding the job.
function Invoke-Sandboxed($sandbox, $file, [string[]]$arguments) {
    $saved = @{}
    # PSModulePath is left unset: a Windows PowerShell 5.1 started from
    # PowerShell 7 would inherit 7's module path and fail to load its own
    # modules; without the variable each PowerShell builds its own.
    $vars = @{
        JOY_CLI_INSTALL_DIR    = Join-Path $sandbox 'bin'
        JOY_CLI_NO_MODIFY_PATH = '1'
        XDG_CONFIG_HOME        = Join-Path $sandbox 'config'
        PSModulePath           = $null
    }
    foreach ($name in $vars.Keys) {
        $saved[$name] = [Environment]::GetEnvironmentVariable($name, 'Process')
        [Environment]::SetEnvironmentVariable($name, $vars[$name], 'Process')
    }
    $stdin = Join-Path $sandbox 'stdin.txt'
    Set-Content -LiteralPath $stdin -Value '' -NoNewline
    $out = Join-Path $sandbox 'out.txt'
    $err = Join-Path $sandbox 'err.txt'
    try {
        $process = Start-Process -FilePath $file -ArgumentList $arguments -PassThru -NoNewWindow `
            -WorkingDirectory $sandbox -RedirectStandardInput $stdin `
            -RedirectStandardOutput $out -RedirectStandardError $err
        if (-not $process.WaitForExit(600000)) {
            $process.Kill()
            throw "$file did not finish within 10 minutes"
        }
        if ($process.ExitCode -ne 0) {
            throw "$file exited $($process.ExitCode): $(Get-Content -Raw $out) $(Get-Content -Raw $err)"
        }
    }
    finally {
        foreach ($name in $vars.Keys) { [Environment]::SetEnvironmentVariable($name, $saved[$name], 'Process') }
    }
}

# The installer of one release, in exactly the form the README gives.
function Install-Release($shell, $sandbox, $url) {
    Invoke-Sandboxed $sandbox $shell @('-ExecutionPolicy', 'Bypass', '-c', "`"irm $url | iex`"")
}

# joy.exe update, from a shell under the machine's own policy: no bypass.
function Update-Joy($shell, $sandbox, $joy) {
    Invoke-Sandboxed $sandbox $shell @('-NoProfile', '-c', "`"& '$joy' update --force; exit `$LASTEXITCODE`"")
}

function Version-Of($exe) {
    $said = & $exe --version
    if ($LASTEXITCODE -ne 0) { throw "$exe --version exited $LASTEXITCODE" }
    return ($said -split ' ')[-1]
}

function Assert-ForgeAnswers($bin) {
    $forge = Join-Path $bin 'joy-forge.exe'
    if (-not (Test-Path -LiteralPath $forge)) { throw "no $forge" }
    & $forge version | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "joy-forge.exe version exited $LASTEXITCODE" }
}

$userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
foreach ($shell in $shells) {
    # -- 1. a fresh install of the latest release -----------------------
    $sandbox = (New-Item -ItemType Directory -Path (Join-Path ([IO.Path]::GetTempPath()) ([guid]::NewGuid().Guid))).FullName
    $bin = Join-Path $sandbox 'bin'
    try {
        Check "${shell}: a fresh install puts joy.exe $($latest.TrimStart('v')) in the install directory" {
            Install-Release $shell $sandbox "https://github.com/$Repo/releases/latest/download/joy-cli-installer.ps1"
            $version = Version-Of (Join-Path $bin 'joy.exe')
            if ($version -ne $latest.TrimStart('v')) { throw "joy.exe --version says $version" }
        }
        Check "${shell}: a fresh install puts joy-forge.exe beside joy.exe and it answers" { Assert-ForgeAnswers $bin }
    }
    finally { Remove-Item -Recurse -Force $sandbox -ErrorAction SilentlyContinue }

    # -- 2. the previous release, then joy.exe update -------------------
    $sandbox = (New-Item -ItemType Directory -Path (Join-Path ([IO.Path]::GetTempPath()) ([guid]::NewGuid().Guid))).FullName
    $bin = Join-Path $sandbox 'bin'
    $joy = Join-Path $bin 'joy.exe'
    try {
        $installed = $false
        Check "${shell}: the installer of $previous installs joy.exe $($previous.TrimStart('v'))" {
            Install-Release $shell $sandbox "https://github.com/$Repo/releases/download/$previous/joy-cli-installer.ps1"
            $version = Version-Of $joy
            if ($version -ne $previous.TrimStart('v')) { throw "joy.exe --version says $version" }
            $script:installed = $true
        }
        if ($installed) {
            Check "${shell}: joy.exe update --force brings joy.exe from $($previous.TrimStart('v')) to $($latest.TrimStart('v'))" {
                Update-Joy $shell $sandbox $joy
                $version = Version-Of $joy
                if ($version -ne $latest.TrimStart('v')) { throw "joy.exe --version says $version" }
            }
            Check "${shell}: after the update joy-forge.exe is there and answers" { Assert-ForgeAnswers $bin }
        }
    }
    finally { Remove-Item -Recurse -Force $sandbox -ErrorAction SilentlyContinue }
}

Check 'the User PATH is left as it was' {
    if ([Environment]::GetEnvironmentVariable('Path', 'User') -ne $userPath) { throw 'an installer changed the User PATH' }
}

Write-Host ''
if ($failures.Count) {
    Write-Host "  $($failures.Count) check(s) failed"
    Write-Host ''
    exit 1
}
Write-Host '  all installer checks passed'
Write-Host ''
