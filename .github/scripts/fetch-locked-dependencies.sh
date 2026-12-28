#!/usr/bin/env bash
set -euo pipefail
source "$(dirname -- "${BASH_SOURCE[0]}")/log.sh"

# Mirror the exact locked grammers commit locally from the official GitHub mirror
# and redirect Codeberg fetches to it so every Cargo step (including downstream
# git-consumer lockfile generation) avoids Codeberg HTTP 503/504 rate limits.
cargo_home="${CARGO_HOME:-$HOME/.cargo}"
mirror="$cargo_home/grammers-mirror.git"
rev="24326e69044e08bd66e6eb3175f65903be6d1a10"
if ! git -C "$mirror" cat-file -e "${rev}^{commit}" 2>/dev/null; then
  rm -rf "$mirror"
  mkdir -p "$mirror"
  git init --bare "$mirror" >/dev/null
  for attempt in 1 2 3; do
    if git -C "$mirror" fetch --depth=1 https://github.com/Lonami/grammers.git "$rev"; then
      git -C "$mirror" update-ref refs/heads/master "$rev"
      git -C "$mirror" symbolic-ref HEAD refs/heads/master
      break
    fi
    if ((attempt == 3)); then
      log WARNING 'GitHub mirror fetch failed after 3 attempts; falling back to direct fetch'
      rm -rf "$mirror"
      break
    fi
    sleep $((attempt * 5))
  done
fi
if git -C "$mirror" cat-file -e "${rev}^{commit}" 2>/dev/null; then
  git config --global "url.file://${mirror}.insteadOf" "https://codeberg.org/Lonami/grammers.git"
fi

delays=(5 10 20 30)
for attempt in 1 2 3 4 5; do
  if cargo fetch --locked; then
    exit 0
  else
    status=$?
  fi
  if ((attempt == 5)); then
    log ERROR 'Locked dependency fetch failed after five attempts'
    exit "$status"
  fi
  delay=${delays[attempt - 1]}
  log WARNING "Locked dependency fetch attempt $attempt of 5 failed; retrying in ${delay}s"
  sleep "$delay"
done
