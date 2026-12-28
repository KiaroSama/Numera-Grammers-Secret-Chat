#!/usr/bin/env bash
set -euo pipefail
source "$(dirname -- "${BASH_SOURCE[0]}")/log.sh"

# Route CI fetches through the official GitHub mirror (exact same commit hashes)
# to avoid Codeberg HTTP 503/504 rate limits on parallel GitHub Actions runners.
git config --global url."https://github.com/Lonami/grammers.git".insteadOf "https://codeberg.org/Lonami/grammers.git"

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
