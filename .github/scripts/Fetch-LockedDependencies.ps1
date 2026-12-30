$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $false
. (Join-Path $PSScriptRoot 'Log.ps1')

# Mirror the exact locked grammers commit locally from the official GitHub mirror
# and redirect Codeberg fetches to it so every Cargo step avoids Codeberg HTTP 503/504.
$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
$cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $HOME '.cargo' }
$mirror = Join-Path $cargoHome 'grammers-mirror.git'
$upstreamHashes = Get-Content -Raw (Join-Path $repoRoot 'vendor\grammers\upstream-hashes.json') | ConvertFrom-Json
$rev = [string]$upstreamHashes.revision
if ($rev -notmatch '^[0-9a-f]{40}$') {
    Write-CiLog ERROR 'Invalid grammers revision in vendor/grammers/upstream-hashes.json'
    exit 1
}
git -C $mirror cat-file -e "$rev^{commit}" 2>$null
if ($LASTEXITCODE -ne 0) {
    if (Test-Path -LiteralPath $mirror) { Remove-Item -LiteralPath $mirror -Recurse -Force }
    New-Item -ItemType Directory -Path $mirror -Force | Out-Null
    git init --bare $mirror | Out-Null
    for ($attempt = 1; $attempt -le 3; $attempt++) {
        git -C $mirror fetch --depth=1 https://github.com/Lonami/grammers.git $rev
        if ($LASTEXITCODE -eq 0) {
            git -C $mirror update-ref refs/heads/master $rev
            git -C $mirror symbolic-ref HEAD refs/heads/master
            break
        }
        if ($attempt -eq 3) {
            Write-CiLog WARNING 'GitHub mirror fetch failed after 3 attempts; falling back to direct fetch'
            Remove-Item -LiteralPath $mirror -Recurse -Force -ErrorAction SilentlyContinue
            break
        }
        Start-Sleep -Seconds ($attempt * 5)
    }
}
git -C $mirror cat-file -e "$rev^{commit}" 2>$null
if ($LASTEXITCODE -eq 0) {
    $mirrorUrl = 'file:///' + ($mirror -replace '\\', '/')
    $env:GIT_CONFIG_COUNT = '1'
    $env:GIT_CONFIG_KEY_0 = "url.$mirrorUrl.insteadOf"
    $env:GIT_CONFIG_VALUE_0 = 'https://codeberg.org/Lonami/grammers.git'
    if ($env:GITHUB_ENV) {
        @(
            "GIT_CONFIG_COUNT=$env:GIT_CONFIG_COUNT"
            "GIT_CONFIG_KEY_0=$env:GIT_CONFIG_KEY_0"
            "GIT_CONFIG_VALUE_0=$env:GIT_CONFIG_VALUE_0"
        ) | Add-Content -LiteralPath $env:GITHUB_ENV -Encoding utf8
    }
}

$delays = 5, 10, 20, 30
for ($attempt = 1; $attempt -le 5; $attempt++) {
    cargo fetch --locked
    $status = $LASTEXITCODE
    if ($status -eq 0) { exit 0 }
    if ($attempt -eq 5) {
        Write-CiLog ERROR 'Locked dependency fetch failed after five attempts'
        exit $status
    }
    $delay = $delays[$attempt - 1]
    Write-CiLog WARNING "Locked dependency fetch attempt $attempt of 5 failed; retrying in ${delay}s"
    Start-Sleep -Seconds $delay
}
