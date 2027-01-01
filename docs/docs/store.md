---
sidebar_position: 6
title: AMUD Store
---

# AMUD Store

AMUD Store browses a live directory of free and open-source self-hosted apps, then installs an app when a pinned local package or a reviewed community Compose recipe exists. The page does not hardcode the catalog. Dashboard business logic never branches on individual app IDs.

## Browse catalog

On first open, the server downloads `awesome-selfhosted/awesome-selfhosted-data` and keeps apps that publish a source repository and a free license. The result is cached beside the database as `store-directory.json` and refreshed after 24 hours. Admins can refresh it from the Store page.

| Variable | Purpose |
| --- | --- |
| `AMUD_STORE_DIRECTORY_URL` | Override the directory archive URL. Must be `https`, or localhost for a test fixture. |
| `AMUD_STORE_DIRECTORY=off` | Skip the remote directory and show only local install packages and cached recipes. |

Browsing an app does not install it. Apps without a pinned package or community recipe can be opened at their source or added to the dashboard as a link to an instance you already run.

## Community recipes

awesome-selfhosted does not ship Compose files. AMUD downloads the CasaOS AppStore archive, keeps each app’s Compose file, ports, volumes, and environment fields, and matches recipes to browse apps by folded id and name. The recipe cache is `store-recipes.json` beside the database.

| Variable | Purpose |
| --- | --- |
| `AMUD_STORE_RECIPES_URL` | Override the recipe archive URL. Must be `https`, or localhost for a test fixture. |
| `AMUD_STORE_RECIPES=off` | Skip community recipes and keep only local pinned packages installable. |

Local pinned packages win when the same app exists in `store-catalog/`. A community app is installable only after an admin reviews images, ports, volumes, secrets, and the rendered Compose file. Bind mounts and host paths need an explicit confirmation. Secrets stay in the env-file path and stay out of Compose YAML and logs.

Community images often use tags rather than digests. After review, the agent resolves each tag to a digest at install time and records that digest on the lockfile. `build:`, `privileged`, host network, and the Docker socket stay rejected.

## What ships

- Live open-source browse directory
- Community Compose recipes with admin review
- Catalog files under `store-catalog/` for pinned installs
- Docker driver that writes a Compose project and runs `docker compose pull/up/ps/down`
- Proxmox LXC driver that creates a container, installs Docker from distribution packages, then runs the same reviewed recipe
- Admin GUI at `/store` with dry-run, live job logs, Installed tab, adopt, and register
- Host CLI: `amud-cli store …` and `scripts/amud-store.sh`
- Agent execution: the server never shells out. GUI jobs are sent to the node agent as `store_job` IPC and logs stream back over SSE

Install and dashboard registration stay separate:

- **Install** mutates the target node through a driver
- **Adopt / register** creates an AMUD app card from the manifest `integration` hook

You can adopt a Pi-hole that is already running without installing it from the Store.

Pi-hole and AdGuard Home still ask for an **app** admin password. That password belongs to the app. Signing in to AMUD as admin does not set it.

## Catalog rules

Each pinned app lives in `store-catalog/<id>/manifest.toml` plus a Compose template. Images must include a tag and `sha256` digest. Local files must include a SHA-256 checksum. Remote `curl | bash` sources are rejected.

The catalog is looked up in this order: `AMUD_STORE_CATALOG`, `./store-catalog`, `../store-catalog`, `store-catalog` beside the binary, `/opt/amud/store-catalog`, `/app/store-catalog`. Services should set `AMUD_STORE_CATALOG` to an absolute path, because a systemd unit without `WorkingDirectory` starts in `/`.

Pinned packages still need a matching catalog copy on the agent. Community jobs send the reviewed recipe and its hash, so every agent does not need the same community files. A manifest that fails validation is skipped and logged, and the rest of the catalog still loads. Check a catalog with:

```bash
amud-cli store verify
```

Catalog files are checksummed byte for byte, so they are stored with LF line endings on every platform (`.gitattributes` enforces this). If you edit a Compose template, recompute its `checksum` from the LF file.

## What a node needs

Store jobs run on the **agent**, never in the dashboard process. The Store node picker shows the detected installer:

- **Docker installer** when the node reports Docker and the `store` capability
- **Proxmox LXC installer** when the node reports `proxmox` and does not have a usable Docker engine
- If a Proxmox node also has Docker, AMUD uses Docker

A Docker node is offered for installs when:

- Docker is enabled on the agent (the Docker or Podman socket is present, or `AMUD_DOCKER=1`). Override the path with `AMUD_DOCKER_SOCK`.
- `docker compose version` works for the agent user, which means the Docker CLI and the Compose v2 plugin are installed
- `AMUD_STORE_DIR` is an absolute path (default `/var/lib/amud/store`)

A local catalog is no longer required for Store readiness.

The Docker image already contains the Docker CLI and the Compose plugin. On a native host, install them from your distribution or from Docker's repository, then confirm:

```bash
amud-cli store preflight
```

When a prerequisite is missing the agent logs `AMUD Store disabled on this node: <reason>`, the Store page shows the node as unavailable, and the server refuses install, upgrade, status and remove requests for it. Adopting an existing service needs none of this. The agent re-checks every five minutes, so installing Docker later does not need an agent restart.

The Compose `:ro` socket mount still allows Docker API writes. Treat the agent as trusted.

Windows agents stay unable to run Store installs.

Proxmox LXC installs create a container with `pct`, require a cached Debian or Ubuntu template, install Docker from distribution packages, then run the reviewed Compose recipe inside that container. AMUD does not execute community helper-script bash from the internet. If no template is cached, the install fails with that reason.

Set `AMUD_NODE_ADDRESS` on the agent to the hostname or IP browsers should use. Card URLs in the catalog point at `127.0.0.1`; when a node reports an address, AMUD rewrites that loopback host before it creates the card. Adopted and registered cards start hidden from guests.

## Secrets, upgrades, and removal

Passwords are not written into the Compose file. The rendered template keeps a `${AMUD_IN_<ID>}` reference, and the value is passed to Compose from a `0600` file in a `0700` directory. Substituted values are YAML-escaped, and `$` is doubled so Compose does not expand agent environment variables. A password input also has a maximum length and, where the manifest sets one, a pattern.

The lockfile entry is written only after the agent reports success. A failed install runs `docker compose down` and keeps volumes. A failed upgrade leaves the running containers as they are. Remove keeps named volumes unless you confirm deleting them. The dashboard refuses a second job for the same app on the same node, and a job that is still open when the agent disconnects, the server restarts, or twenty minutes pass is marked failed.

An upgrade reuses the inputs stored at install. A blank password in an upgrade form keeps the stored secret.

Dry-run and install check that each requested host port is free. A CLI install records `cli-install.json` under the store directory. The dashboard Installed tab does not list that install until you adopt the app. Pass secrets with `--set-file name=path` rather than `--set name=value`.

The server sends the catalog version and a fingerprint of the manifest and Compose file with every pinned job. Community jobs send the reviewed recipe hash instead. The agent refuses the job if its own copy differs. Each agent runs one Store job at a time.

Docker and Proxmox installs were not exercised on this development host, which has no Docker daemon and is not a Proxmox node.

## CLI

```bash
amud-cli store list
amud-cli store verify
amud-cli store preflight
amud-cli store show pihole
amud-cli store dry-run pihole --driver docker --set password=secret
amud-cli store install pihole --driver docker --default
amud-cli store status pihole --driver docker
amud-cli store remove pihole --driver docker
amud-cli store remove pihole --driver docker --delete-volumes
```

`--default` uses manifest defaults. `--advanced` prompts for every input. CLI host installs run locally and do not need the dashboard process.

The CLI writes to `AMUD_STORE_DIR` (default `/var/lib/amud/store`), so run it as root or point that variable at a directory you own. From a source checkout, `scripts/amud-store.sh` sets both Store variables to paths inside the repository.

## Remaining limits

Unsigned community recipes still need admin review. Systemd and local-binary installs are not offered. Community helper scripts from the internet are not executed. A Proxmox install needs a cached LXC template and a working `pct` on the node.
