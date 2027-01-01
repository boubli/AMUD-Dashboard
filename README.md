<div align="center">
  <img src="https://raw.githubusercontent.com/boubli/AMUD-Dashboard/main/docs/static/img/amud-logo-github.png" alt="AMUD Logo" width="300" />
</div>

# AMUD Dashboard

[![GitHub Release](https://img.shields.io/github/v/release/boubli/AMUD-Dashboard?style=flat-square)](https://github.com/boubli/AMUD-Dashboard/releases/latest)
[![Docker Pulls](https://img.shields.io/docker/pulls/tradmss/amud-dashboard?style=flat-square)](https://hub.docker.com/r/tradmss/amud-dashboard)
[![Unraid CA — Dashboard](https://img.shields.io/badge/Unraid%20CA-Dashboard-f15a22?style=flat-square)](https://ca.unraid.net/apps/amud-dashboard-1kdo2c91lbzwj1?q=amud)
[![Unraid CA — Agent](https://img.shields.io/badge/Unraid%20CA-Agent-f15a22?style=flat-square)](https://ca.unraid.net/apps/amud-agent-1h08djw0cqqurs?q=amud)

[English](README.md) | [Español](readmes/README.es.md) | [Português](readmes/README.pt.md) | [Français](readmes/README.fr.md) | [Deutsch](readmes/README.de.md) | [Italiano](readmes/README.it.md) | [Русский](readmes/README.ru.md) | [中文](readmes/README.zh.md) | [日本語](readmes/README.ja.md) | [हिन्दी](readmes/README.hi.md) | [한국어](readmes/README.ko.md) | [العربية](readmes/README.ar.md)

**[Changelog](https://boubli.github.io/AMUD-Dashboard/docs/changelog)** · **[Blog](https://boubli.github.io/AMUD-Dashboard/blog)** · **[Theme Gallery](https://boubli.github.io/AMUD-Dashboard/themes)** · **[Roadmap](https://boubli.github.io/AMUD-Dashboard/docs/roadmap)** · **[Docs](https://boubli.github.io/AMUD-Dashboard/)** · **[FAQ](https://boubli.github.io/AMUD-Dashboard/docs/faq)**

### What's new in v1.9.10

- **AMUD Store** — browse the open-source directory, review a community Compose recipe, and install on Docker or Proxmox LXC from the selected node.
- **Admin 2FA** — two-factor authentication is optional. An admin turns it on or off in **Settings → Account security**.
- **Store passwords** — Pi-hole and AdGuard Home ask for the app password. Signing in to AMUD as admin does not set it.

### What's new in v1.9.9

- **Account security** — password and two-factor controls live under **Settings → Account security**. The top bar no longer carries a separate Account security button.
- **Add App** — choose **Add a link** for the usual name, URL, and integration, or **Install from Store** to install a catalog app.
- **AMUD Store** — catalog installs run through the agent when Docker Compose is available. `amud-cli store` and the admin Store page share the same catalog.
- **Security** — mutual agent handshake, tighter Proxmox token handling, login limits, and OIDC/LDAP checks. Remote agents on plain TCP need TLS or `AMUD_AGENT_ALLOW_PLAINTEXT=1`.

### What's new in v1.9.8

- **Security** — `serde_json` 1.0.157 (clears RUSTSEC-2026-0649 / 0650 / 0659)
- **CI** — removed the dedicated Security audit workflow

### What's new in v1.9.7

- **Security** — `cookie` 0.18.3, `url` 2.5.9, and `pin-project-lite` 0.2.19 (clears RUSTSEC-2026-0594 / RUSTSEC-2026-0592)

### What's new in v1.9.6

- **French interface** — optional, under **Settings → Appearance → Interface language** (English stays the default) ([#18](https://github.com/boubli/AMUD-Dashboard/pull/18), thanks [@Lib-LOCALE](https://github.com/Lib-LOCALE))
- **Catppuccin Frappé theme** — pastel blue-gray with mauve accents, and a Catppuccin Latte light mode ([#18](https://github.com/boubli/AMUD-Dashboard/pull/18))
- **SiteWatcher Custom API preset** — Availability and Checks from a public status-page `/data?days=1` feed ([#21](https://github.com/boubli/AMUD-Dashboard/issues/21), thanks [@NikKurkov](https://github.com/NikKurkov))
- **Security** — `rusqlite` 0.42 / SQLite 3.54.1 and `quinn-udp` 0.5.16

### What's new in v1.9.5

- **Nodes polish** — strip hidden until 2+ agents; **Settings → Agents / Nodes** live table + env snippets
- **Theme icon styles** — Settings/topbar icons change glyph/style with the theme (not only color)
- **Add App CTA** — larger primary action vs Settings / Sign Out
- **Upgrade docs** — Native / Proxmox, Docker, and Unraid steps in every release notes tag

### What's new in v1.9.4

- **Multi-node agents** — one AMUD server, agents on every Proxmox / Unraid / CasaOS / Docker host ([Multi-node docs](https://boubli.github.io/AMUD-Dashboard/docs/multi-node/overview))
- **TCP + optional TLS** — remote agents over VPN or TLS; UDS stays for co-located installs

Full history: **[Changelog](https://boubli.github.io/AMUD-Dashboard/docs/changelog)**

### Release status (2027-01-01)

Last **5** validated releases (full history: **[Changelog](https://boubli.github.io/AMUD-Dashboard/docs/changelog)**):

- `v1.9.10` (current latest recommended)
- `v1.9.9`
- `v1.9.8`
- `v1.9.7`
- `v1.9.6`

**Do not use:** `v1.8.6`, `v1.8.5` (layout), `v1.5.5.4`, `v1.5.6.1`, `v1.6.1` (withdrawn or broken).

![AMUD Dashboard UI](https://raw.githubusercontent.com/boubli/AMUD-Dashboard/main/docs/static/img/AMUD-Dashboard.png)

**Unify your homelab.** A fast, Rust-powered, zero-YAML dashboard with live Proxmox & Docker telemetry, container controls, and integrations for popular self-hosted services — all from the UI. Run **one server** and optional **agents on every host** (multi-node).

Unlike legacy dashboards (Heimdall, Homepage, Homarr) that run on heavy runtimes (PHP-FPM, Node.js) and rely on complex nested YAML configuration files, AMUD is written in compiled Rust and persisted entirely in SQLite. Combined, the server and telemetry agent idle at **30–50 MB of RAM** (peak ~150 MB with a full integration grid) with sub-millisecond route execution.

**Homepage & Homarr parity:** AMUD ships integration cache, Homepage YAML import, Custom API widgets, LDAP, per-user boards, Plex/Jellyfin cards, and a growing long-tail catalog — see [Comparison](https://boubli.github.io/AMUD-Dashboard/docs/comparison).

## Architecture & Design Decisions

AMUD Dashboard is split into two native binaries:
1. **`amud-server`**: Axum-based web server serving server-rendered HTML (templated via Alpine.js) and managing state via SQLite. **One server** can accept many agents.
2. **`amud-agent`**: Standalone daemon on each homelab host (Proxmox, Unraid, CasaOS, Docker, …). It streams host + container telemetry over UDS (local) or TCP/TLS (remote). See [Remote agents / multi-node](https://boubli.github.io/AMUD-Dashboard/docs/installation/remote-agents).

```mermaid
graph TD
    User[Web Browser] -->|HTML / WebSockets| Server[amud-server]
    Server -->|SQLite WAL| DB[(amud.db)]
    AgentLocal[amud-agent Local] -->|UDS| Server
    AgentRemote[amud-agent Remote] -->|TCP or TLS| Server
    AgentLocal -->|HTTPS REST| PVE[Proxmox VE API]
    AgentLocal -->|Unix Socket| Docker[Docker Daemon]
    AgentRemote -->|HTTPS REST| PVE2[Other PVE / Docker]
```

### Technical Stack Justifications

#### Rust & Axum
* **No Runtime Overhead**: Compiles directly to native machine code. Eliminates the JVM/V8 startup and heap overhead.
* **Concurrent Event Loop (Tokio)**: Telemetry streams and third-party integrations (AdGuard, Pi-hole, Plex, Home Assistant) poll concurrently on Tokio green threads. Telemetry is serialized once per poll tick and broadcasted to WebSockets using a `tokio::sync::watch` channel.

#### SQLite Persistence (`rusqlite`)
* **Zero YAML**: Configuration is stored in an embedded SQLite database. Layouts, category tabs, and settings are configured directly via the UI, bypassing YAML syntax headaches.
* **Performance**: Configured in WAL (Write-Ahead Logging) mode, enabling concurrent reads and low-latency writes without external network overhead.

#### Direct Telemetry Collection
* **Zero Shell Subprocesses**: Legacy solutions fork system calls like `pvesh` or `curl` every few seconds to grab container stats, resulting in high CPU overhead.
* **Natively Networked**: `amud-agent` utilizes `hyper` and `rustls` to send native HTTPS REST API calls to Proxmox VE and reads the Docker daemon directly over the UNIX socket via `hyperlocal`.

---

## Telemetry Configuration

### Proxmox VE Integration
Host metrics function automatically. For LXC container monitoring, the agent must be authenticated to the Proxmox VE REST API.

#### 1. Generate API Token
In the Proxmox VE Web UI:
1. Navigate to **Datacenter → Permissions → API Tokens**.
2. Click **Add**. Select User (e.g., `root@pam`) and Token ID (e.g., `amud`).
3. **Uncheck** *Privilege Separation* so the token inherits the user's VM/System audit permissions.
4. Copy the returned Secret key.

#### 2. Pass Token to Agent
Set the environment variable on the host running the agent:
```bash
PVE_API_TOKEN=PVEAPIToken=root@pam!amud=XXXXXXXX-XXXX-XXXX-XXXX-XXXXXXXXXXXX
```

---

## Deployment

### Docker Compose

For containerized hosts on **x86_64/amd64** (combines server and agent communicating over a shared volume for the Unix socket).

**ARM64 hosts:** Docker images are amd64-only. Use [native install](https://boubli.github.io/AMUD-Dashboard/docs/installation/linux) or `update-amud.sh` with release `*-arm64` binaries instead.

```yaml
version: '3.8'

services:
  app:
    image: tradmss/amud-dashboard:latest
    container_name: amud_app
    restart: always
    ports:
      - "8000:8000"
    environment:
      - PORT=8000
      - BIND_ADDR=0.0.0.0
      - DB_PATH=/app/data/amud.db
      - PUID=99
      - PGID=100
      - AMUD_SOCKET_MODE=666
      - AMUD_SOCKET_PATH=/var/run/amud/amud.sock
      - AMUD_AGENT_SECRET=change-me-to-a-long-random-string # MUST match the agent secret below
    cap_drop:
      - ALL
    security_opt:
      - no-new-privileges:true
    volumes:
      - ./data:/app/data
      - amud_run:/var/run/amud

  agent:
    image: tradmss/amud-dashboard:latest
    container_name: amud_agent
    entrypoint: ["/app/amud-agent"]
    restart: always
    environment:
      - AMUD_SOCKET_PATH=/var/run/amud/amud.sock
      - AMUD_AGENT_SECRET=change-me-to-a-long-random-string # MUST match the app secret above
      - AMUD_DOCKER=1 # Auto-enabled when docker.sock is mounted; set 0 to disable
    cap_drop:
      - ALL
    security_opt:
      - no-new-privileges:true
    volumes:
      - amud_run:/var/run/amud
      - /var/run/docker.sock:/var/run/docker.sock:ro

volumes:
  amud_run:
    name: amud_run
```

### Unraid (Community Applications)

Install **both** apps from Unraid’s Apps tab (they need to talk to each other):

- [AMUD Dashboard](https://ca.unraid.net/apps/amud-dashboard-1kdo2c91lbzwj1?q=amud)
- [AMUD Agent](https://ca.unraid.net/apps/amud-agent-1h08djw0cqqurs?q=amud)

Use the **same** Agent Secret on both. Full guide: [Unraid install docs](https://boubli.github.io/AMUD-Dashboard/docs/installation/unraid)

**First-boot permission error?** If the dashboard log shows `.amud-secrets-key: Permission denied`, update to **v1.7.2+** and recreate the container, or see [troubleshooting](https://boubli.github.io/AMUD-Dashboard/docs/troubleshooting#unraid-secrets-key-permission-denied) and [appdata permissions](https://boubli.github.io/AMUD-Dashboard/docs/installation/unraid#permission-errors-on-appdata).

Template XML lives in [`templates/`](templates/) with [`ca_profile.xml`](ca_profile.xml) for Community Applications submission.

### Proxmox LXC Autopilot Script
For native installation within a Proxmox VE LXC container (running outside Docker), execute this on your Proxmox VE host:
```bash
curl -sSL https://github.com/boubli/AMUD-Dashboard/releases/latest/download/setup-amud.sh | bash
```

---

## Production Resource Footprint

| Dimension | Heimdall (Legacy PHP) | AMUD Dashboard (Rust) |
| :--- | :--- | :--- |
| **Engine** | PHP 8+ / Laravel | Rust / Axum / Tokio |
| **Execution Overhead** | High (Interpreted PHP-FPM) | Zero (Native Machine Code) |
| **Asset Delivery** | Disk reads per request | Embedded in binary via `include_str!` |
| **Idle RAM Footprint** | ~150MB | **30–50 MB** (peak ~150 MB) |
| **Startup / Boot Time**| ~2 - 5 seconds | **Sub-millisecond** |

---

## For developers

Before you push Rust changes, run the same checks as GitHub CI:

```powershell
# Windows
.\scripts\ci-check.ps1
```

```bash
# Linux / macOS / Git Bash
./scripts/ci-check.sh
```

Optional: install a pre-push hook with `./scripts/install-git-hooks.sh` so `cargo fmt` failures never reach CI again.

---

## Support & Donation

**Bugs and feature requests:** [GitHub Issues](https://github.com/boubli/AMUD-Dashboard/issues) (preferred — tracked per release)  
**Questions and chat:** [GitHub Discussions](https://github.com/boubli/AMUD-Dashboard/discussions)  
**Docs / troubleshooting:** [boubli.github.io/AMUD-Dashboard/docs](https://boubli.github.io/AMUD-Dashboard)

* [GitHub Sponsors](https://github.com/sponsors/boubli)
* [Donate via Stripe](https://buy.stripe.com/cNi14n6b9a7v5Jg4Rq4ko00)
* [Ko-fi](https://ko-fi.com/Youssefboubli)
