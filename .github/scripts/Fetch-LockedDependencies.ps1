$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $false
. (Join-Path $PSScriptRoot 'Log.ps1')

# Mirror the exact locked grammers commit locally from the official GitHub mirror
# and redirect Codeberg fetches to it so every Cargo step avoids Codeberg HTTP 503/504.
$cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $HOME '.cargo' }
$mirror = Join-Path $cargoHome 'grammers-mirror.git'
$rev = '24326e69044e08bd66e6eb3175f65903be6d1a10'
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
    git config --global "url.$mirrorUrl.insteadOf" 'https://codeberg.org/Lonami/grammers.git'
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
