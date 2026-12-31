---
sidebar_position: 6
title: AMUD Store
---

# AMUD Store

AMUD Store installs catalog apps from declarative manifests. Dashboard business logic never branches on Pi-hole, AdGuard Home, or Uptime Kuma IDs.

## What v1 ships

- Catalog files under `store-catalog/`
- Docker driver that writes a pinned Compose project and runs `docker compose pull/up/ps/down`
- Admin GUI at `/store` with dry-run, live job logs, Installed tab, adopt, and register
- Host CLI: `amud-cli store …` and `scripts/amud-store.sh`
- Agent execution: the server never shells out. GUI jobs are sent to the node agent as `store_job` IPC and logs stream back over SSE

Install and dashboard registration stay separate:

- **Install** mutates the target node through a driver
- **Adopt / register** creates an AMUD app card from the manifest `integration` hook

You can adopt a Pi-hole that is already running without installing it from the Store.

## Catalog rules

Each app lives in `store-catalog/<id>/manifest.toml` plus a Compose template. Images must include a tag and `sha256` digest. Local files must include a SHA-256 checksum. Remote `curl | bash` sources are rejected.

Set `AMUD_STORE_CATALOG` if the catalog is not in `./store-catalog` or `/app/store-catalog`.

## Docker capability

Store installs need the **agent**, not the unprivileged dashboard container, to talk to Docker:

- Mount `/var/run/docker.sock` on the agent
- Leave `AMUD_DOCKER` enabled so the agent advertises the `store` capability
- Give the agent a writable work directory (`AMUD_STORE_DIR`, default `data/store`)

The Compose `:ro` socket mount still allows Docker API writes. Treat the agent as trusted.

Proxmox LXC and local-binary drivers accept dry-run scaffolding in v1 and return a clear “not implemented” error if you try to execute them.

## CLI

```bash
amud-cli store list
amud-cli store show pihole
amud-cli store dry-run pihole --driver docker --set password=secret
amud-cli store install pihole --driver docker --default
amud-cli store status pihole --driver docker
```

`--default` uses manifest defaults. `--advanced` prompts for every input. CLI host installs run locally and do not need the dashboard process.

## Out of v1

Remote catalog fetch, unsigned community repos, systemd driver, and real `pct create` provisioning are not included.
