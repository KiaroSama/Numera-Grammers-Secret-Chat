$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $false
. (Join-Path $PSScriptRoot 'Log.ps1')

# Pre-seed Cargo's git DB from the official GitHub mirror using the exact locked
# commit hash so parallel CI jobs avoid Codeberg HTTP 503/504 rate limits and
# never miss commits unreachable from the mirror's default branch.
$cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $HOME '.cargo' }
$db = Join-Path $cargoHome 'git/db/grammers-8937e3b5288aa015'
$rev = '24326e69044e08bd66e6eb3175f65903be6d1a10'
git -C $db cat-file -e "$rev^{commit}" 2>$null
if ($LASTEXITCODE -ne 0) {
    if (Test-Path -LiteralPath $db) { Remove-Item -LiteralPath $db -Recurse -Force }
    New-Item -ItemType Directory -Path $db -Force | Out-Null
    git init --bare $db | Out-Null
    for ($attempt = 1; $attempt -le 3; $attempt++) {
        git -C $db fetch --depth=1 https://github.com/Lonami/grammers.git $rev
        if ($LASTEXITCODE -eq 0) {
            git -C $db update-ref refs/remotes/origin/HEAD $rev
            git -C $db update-ref refs/remotes/origin/master $rev
            git -C $db update-ref "refs/commit/$rev" $rev
            break
        }
        if ($attempt -eq 3) {
            Write-CiLog WARNING 'GitHub mirror pre-seed failed after 3 attempts; falling back to cargo fetch'
            Remove-Item -LiteralPath $db -Recurse -Force -ErrorAction SilentlyContinue
            break
        }
        Start-Sleep -Seconds ($attempt * 5)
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
