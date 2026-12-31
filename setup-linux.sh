#!/usr/bin/env bash
# Distro-aware native installer. Downloads a tagged release, verifies SHA256SUMS,
# and installs an unprivileged systemd or OpenRC service. It does not pipe from main.
set -euo pipefail

REPO="boubli/AMUD-Dashboard"
PREFIX="/opt/amud"
TAG="${AMUD_RELEASE_TAG:-}"

if [[ "$(id -u)" -ne 0 ]]; then
  echo "run as root" >&2
  exit 1
fi

if [[ -z "$TAG" ]]; then
  TAG=$(curl --proto '=https' --tlsv1.2 -fsSL "https://api.github.com/repos/${REPO}/releases/latest" | sed -n 's/.*"tag_name":[[:space:]]*"\([^"]*\)".*/\1/p' | head -n1)
fi
if [[ -z "$TAG" ]]; then
  echo "could not resolve a release tag" >&2
  exit 1
fi

arch=$(uname -m)
case "$arch" in
  x86_64|amd64) suffix="" ;;
  aarch64|arm64) suffix="-arm64" ;;
  *) echo "unsupported architecture: $arch" >&2; exit 1 ;;
esac

. /etc/os-release
echo "installing AMUD ${TAG} on ${ID:-unknown} (${arch})"

workdir=$(mktemp -d)
trap 'rm -rf "$workdir"' EXIT
base="https://github.com/${REPO}/releases/download/${TAG}"
curl --proto '=https' --tlsv1.2 -fsSL -o "$workdir/SHA256SUMS" "$base/SHA256SUMS"

fetch() {
  local name="$1"
  curl --proto '=https' --tlsv1.2 -fsSL -o "$workdir/$name" "$base/$name"
  local expected actual
  expected=$(grep -E "[[:space:]/]${name}$" "$workdir/SHA256SUMS" | awk '{print $1}')
  actual=$(sha256sum "$workdir/$name" | awk '{print $1}')
  if [[ -z "$expected" || "$expected" != "$actual" ]]; then
    echo "checksum mismatch for $name" >&2
    exit 1
  fi
}

fetch "amud-server${suffix}"
fetch "amud-agent${suffix}"
fetch "amud-cli${suffix}"
fetch "ui.tar.gz"
fetch "store-catalog.tar.gz"

id -u amud >/dev/null 2>&1 || useradd --system --home "$PREFIX" --shell /usr/sbin/nologin amud || adduser -S -D -H -h "$PREFIX" amud
mkdir -p "$PREFIX/data" "$PREFIX/run" "$PREFIX/ui" /etc/amud /var/lib/amud/store
install -m 755 "$workdir/amud-server${suffix}" /usr/local/bin/amud-server
install -m 755 "$workdir/amud-agent${suffix}" /usr/local/bin/amud-agent
install -m 755 "$workdir/amud-cli${suffix}" /usr/local/bin/amud-cli
tar -xzf "$workdir/ui.tar.gz" -C "$PREFIX"
tar -xzf "$workdir/store-catalog.tar.gz" -C "$PREFIX"
chown -R amud:amud "$PREFIX"
chmod 700 /var/lib/amud/store

if [[ ! -f /etc/amud/amud.env ]]; then
  secret=$(openssl rand -hex 32)
  umask 077
  printf 'AMUD_AGENT_SECRET=%s\n' "$secret" > /etc/amud/amud.env
  chmod 600 /etc/amud/amud.env
fi

if command -v systemctl >/dev/null 2>&1; then
  cat > /etc/systemd/system/amud-server.service <<'EOF'
[Unit]
Description=AMUD Dashboard Server
After=network.target

[Service]
Type=simple
User=amud
Group=amud
WorkingDirectory=/opt/amud
EnvironmentFile=/etc/amud/amud.env
Environment=PORT=8000
Environment=BIND_ADDR=0.0.0.0
Environment=DB_PATH=/opt/amud/data/amud.db
Environment=AMUD_SOCKET_PATH=/opt/amud/run/amud.sock
Environment=AMUD_STORE_CATALOG=/opt/amud/store-catalog
ExecStart=/usr/local/bin/amud-server
Restart=always
MemoryHigh=150M
MemoryMax=200M
NoNewPrivileges=yes
ProtectSystem=strict
ReadWritePaths=/opt/amud

[Install]
WantedBy=multi-user.target
EOF
  cat > /etc/systemd/system/amud-agent.service <<'EOF'
[Unit]
Description=AMUD Telemetry Agent
After=network.target

[Service]
Type=simple
EnvironmentFile=/etc/amud/amud.env
Environment=AMUD_SOCKET_PATH=/opt/amud/run/amud.sock
Environment=AMUD_STORE_CATALOG=/opt/amud/store-catalog
Environment=AMUD_STORE_DIR=/var/lib/amud/store
ExecStart=/usr/local/bin/amud-agent
Restart=always

[Install]
WantedBy=multi-user.target
EOF
  systemctl daemon-reload
  systemctl enable --now amud-server amud-agent
elif command -v rc-update >/dev/null 2>&1; then
  install -m 755 "$(dirname "$0")/packaging/openrc/amud-server" /etc/init.d/amud-server
  install -m 755 "$(dirname "$0")/packaging/openrc/amud-agent" /etc/init.d/amud-agent
  rc-update add amud-server default
  rc-update add amud-agent default
  rc-service amud-server start
  rc-service amud-agent start
else
  echo "no systemd or OpenRC found; binaries are installed but not started" >&2
fi

echo "AMUD ${TAG} installed. The first admin password is printed once in the server log."
