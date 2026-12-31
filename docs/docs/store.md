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

The catalog is looked up in this order: `AMUD_STORE_CATALOG`, `./store-catalog`, `../store-catalog`, `store-catalog` beside the binary, `/opt/amud/store-catalog`, `/app/store-catalog`. Services should set `AMUD_STORE_CATALOG` to an absolute path, because a systemd unit without `WorkingDirectory` starts in `/`.

The dashboard and every agent that installs apps each need a copy of the catalog. A manifest that fails validation is skipped and logged, and the rest of the catalog still loads. Check a catalog with:

```bash
amud-cli store verify
```

Catalog files are checksummed byte for byte, so they are stored with LF line endings on every platform (`.gitattributes` enforces this). If you edit a Compose template, recompute its `checksum` from the LF file.

## What a node needs

Store jobs run on the **agent**, never in the dashboard process. A node is offered for installs only when its agent reports the `store` capability, which requires all of these:

- Docker is enabled on the agent (`/var/run/docker.sock` is present, or `AMUD_DOCKER=1`)
- `docker compose version` works for the agent user, which means the Docker CLI and the Compose v2 plugin are installed
- A catalog with at least one valid manifest is readable
- `AMUD_STORE_DIR` is an absolute path (default `/var/lib/amud/store`)

The Docker image already contains the Docker CLI and the Compose plugin. On a native host, install them from your distribution or from Docker's repository, then confirm:

```bash
amud-cli store preflight
```

When a prerequisite is missing the agent logs `AMUD Store disabled on this node: <reason>`, the Store page shows the node as unavailable, and the server refuses install, upgrade, status and remove requests for it. Adopting an existing service needs none of this. The agent re-checks every five minutes, so installing Docker later does not need an agent restart.

The Compose `:ro` socket mount still allows Docker API writes. Treat the agent as trusted.

Proxmox LXC and local-binary drivers accept dry-run scaffolding in v1 and return a clear “not implemented” error if you try to execute them.

## CLI

```bash
amud-cli store list
amud-cli store verify
amud-cli store preflight
amud-cli store show pihole
amud-cli store dry-run pihole --driver docker --set password=secret
amud-cli store install pihole --driver docker --default
amud-cli store status pihole --driver docker
```

`--default` uses manifest defaults. `--advanced` prompts for every input. CLI host installs run locally and do not need the dashboard process.

The CLI writes to `AMUD_STORE_DIR` (default `/var/lib/amud/store`), so run it as root or point that variable at a directory you own. From a source checkout, `scripts/amud-store.sh` sets both Store variables to paths inside the repository.

## Out of v1

Remote catalog fetch, unsigned community repos, systemd driver, and real `pct create` provisioning are not included.
