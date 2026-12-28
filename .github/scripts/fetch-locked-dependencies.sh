#!/usr/bin/env bash
set -euo pipefail
source "$(dirname -- "${BASH_SOURCE[0]}")/log.sh"

# Pre-seed Cargo's git DB from the official GitHub mirror using the exact locked
# commit hash so parallel CI jobs avoid Codeberg HTTP 503/504 rate limits and
# never miss commits unreachable from the mirror's default branch.
cargo_home="${CARGO_HOME:-$HOME/.cargo}"
db="$cargo_home/git/db/grammers-8937e3b5288aa015"
rev="24326e69044e08bd66e6eb3175f65903be6d1a10"
if ! git -C "$db" cat-file -e "${rev}^{commit}" 2>/dev/null; then
  rm -rf "$db"
  mkdir -p "$db"
  git init --bare "$db" >/dev/null
  for attempt in 1 2 3; do
    if git -C "$db" fetch --depth=1 https://github.com/Lonami/grammers.git "$rev"; then
      git -C "$db" update-ref refs/remotes/origin/HEAD "$rev"
      git -C "$db" update-ref refs/remotes/origin/master "$rev"
      git -C "$db" update-ref "refs/commit/$rev" "$rev"
      break
    fi
    if ((attempt == 3)); then
      log WARNING 'GitHub mirror pre-seed failed after 3 attempts; falling back to cargo fetch'
      rm -rf "$db"
      break
    fi
    sleep $((attempt * 5))
  done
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
