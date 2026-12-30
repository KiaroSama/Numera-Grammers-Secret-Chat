#!/usr/bin/env bash
set -euo pipefail
source "$(dirname -- "${BASH_SOURCE[0]}")/log.sh"

# Mirror the exact locked grammers commit locally from the official GitHub mirror
# and redirect Codeberg fetches to it so every Cargo step (including downstream
# git-consumer lockfile generation) avoids Codeberg HTTP 503/504 rate limits.
repo_root="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.." && pwd -P)"
cargo_home="${CARGO_HOME:-$HOME/.cargo}"
mirror="$cargo_home/grammers-mirror.git"
rev="$(jq -er '.revision' "$repo_root/vendor/grammers/upstream-hashes.json")"
if ! [[ "$rev" =~ ^[0-9a-f]{40}$ ]]; then
  log ERROR 'Invalid grammers revision in vendor/grammers/upstream-hashes.json'
  exit 1
fi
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
  export GIT_CONFIG_COUNT=1
  export GIT_CONFIG_KEY_0="url.file://${mirror}.insteadOf"
  export GIT_CONFIG_VALUE_0="https://codeberg.org/Lonami/grammers.git"
  if [[ -n "${GITHUB_ENV:-}" ]]; then
    {
      printf 'GIT_CONFIG_COUNT=%s\n' "$GIT_CONFIG_COUNT"
      printf 'GIT_CONFIG_KEY_0=%s\n' "$GIT_CONFIG_KEY_0"
      printf 'GIT_CONFIG_VALUE_0=%s\n' "$GIT_CONFIG_VALUE_0"
    } >> "$GITHUB_ENV"
  fi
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
