#!/usr/bin/env bash
# Optional local Linux build. Does not install Docker or use remote CI.
set -euo pipefail
umask 077
cd "$(dirname "$0")/.."
if [[ $# != 1 ]]; then echo "Usage: bash tools/linux_container.sh NEW_OUTPUT_DIRECTORY" >&2; exit 2; fi
dest=$(python3 -c 'from pathlib import Path; import sys; p=Path(sys.argv[1]).resolve(); sys.exit("Choose an unused directory outside the repository") if p.exists() or Path.cwd() in p.parents else print(p)' "$1")
command -v docker >/dev/null || { echo "No Docker CLI. Nothing installed or downloaded." >&2; exit 1; }
endpoint=${DOCKER_HOST:-}
if [[ -n "${DOCKER_CONTEXT:-}" || -z "$endpoint" ]]; then
  endpoint=$(docker context inspect --format '{{.Endpoints.docker.Host}}')
fi
case "$endpoint" in unix:///*) ;; *) echo 'A local Docker Unix socket is required.' >&2; exit 1;; esac
unset DOCKER_CONTEXT
export DOCKER_HOST="$endpoint"
[[ $(docker info --format '{{.OSType}}') == linux ]] || { echo 'Linux containers required.' >&2; exit 1; }
[[ -z "$(git status --porcelain)" ]] || { echo 'Build from a clean candidate checkout.' >&2; exit 1; }
version=$(awk -F'"' '/^channel =/{print $2}' rust-toolchain.toml)
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || exit 1
image="docker.io/library/rust:$version-slim-bookworm"
mkdir -m 700 "$dest"
rev=$(git rev-parse HEAD)
# Stream the committed snapshot only. No home, source, credential or socket mount.
git archive --format=tar "$rev" | docker run --rm -i --platform linux/amd64 \
  --cpus 2 --mount "type=bind,src=$dest,dst=/output" \
  -e CARGO_BUILD_JOBS=2 -e CARGO_INCREMENTAL=0 -e DEBIAN_FRONTEND=noninteractive \
  "$image" bash -euc '
    mkdir /src
    cd /src
    tar xf -
    apt-get update -qq
    apt-get install -y --no-install-recommends build-essential pkg-config python3 git ca-certificates \
      libasound2-dev libfontconfig1-dev libfreetype-dev libssl-dev libxkbcommon-dev \
      libxkbcommon-x11-dev libwayland-dev libxcb1-dev libxcb-xkb-dev libx11-xcb-dev \
      libx11-dev libxrender-dev libxi-dev libxrandr-dev libxcursor-dev libxkbfile-dev \
      libudev-dev libdbus-1-dev libvulkan-dev libzstd-dev libclang-dev
    cargo fetch --locked
    export CARGO_NET_OFFLINE=true
    python3 tools/test_audit.py
    python3 tools/sources.py
    python3 tools/portable_review.py linux /review
    cd /review
    sha256sum -c SHA256SUMS
    cp *.zip SHA256SUMS audit.json /output/
  '
printf '%s\n' "$rev" > "$dest/source-commit.txt"
echo 'Local ZIP created. Desktop launch and playback still require a Linux desktop.'
