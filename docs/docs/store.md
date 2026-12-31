---
sidebar_position: 6
title: AMUD Store
---

# AMUD Store

AMUD Store browses a live directory of free and open-source self-hosted apps, then installs an app only when a pinned local manifest exists. The page does not hardcode the catalog. Dashboard business logic never branches on individual app IDs.

## Browse catalog

On first open, the server downloads `awesome-selfhosted/awesome-selfhosted-data` and keeps apps that publish a source repository and a free license. The result is cached beside the database as `store-directory.json` and refreshed after 24 hours. Admins can refresh it from the Store page.

| Variable | Purpose |
| --- | --- |
| `AMUD_STORE_DIRECTORY_URL` | Override the directory archive URL. Must be `https`, or localhost for a test fixture. |
| `AMUD_STORE_DIRECTORY=off` | Skip the remote directory and show only local install packages. |

Browsing an app does not install it. Apps without a pinned package can be opened at their source or added to the dashboard as a link to an instance you already run.

## What v1 ships

- Live open-source browse directory
- Catalog files under `store-catalog/` for pinned installs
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

- Docker is enabled on the agent (the Docker or Podman socket is present, or `AMUD_DOCKER=1`). Override the path with `AMUD_DOCKER_SOCK`.
- `docker compose version` works for the agent user, which means the Docker CLI and the Compose v2 plugin are installed
- A catalog with at least one valid manifest is readable
- `AMUD_STORE_DIR` is an absolute path (default `/var/lib/amud/store`)

The Docker image already contains the Docker CLI and the Compose plugin. On a native host, install them from your distribution or from Docker's repository, then confirm:

```bash
amud-cli store preflight
```

When a prerequisite is missing the agent logs `AMUD Store disabled on this node: <reason>`, the Store page shows the node as unavailable, and the server refuses install, upgrade, status and remove requests for it. Adopting an existing service needs none of this. The agent re-checks every five minutes, so installing Docker later does not need an agent restart.

The Compose `:ro` socket mount still allows Docker API writes. Treat the agent as trusted.

Only the Docker driver is listed. Proxmox LXC and local-binary drivers are not offered.

Set `AMUD_NODE_ADDRESS` on the agent to the hostname or IP browsers should use. Card URLs in the catalog point at `127.0.0.1`; when a node reports an address, AMUD rewrites that loopback host before it creates the card. Adopted and registered cards start hidden from guests.

## Secrets, upgrades, and removal

Passwords are not written into the Compose file. The rendered template keeps a `${AMUD_IN_<ID>}` reference, and the value is passed to Compose from a `0600` file in a `0700` directory. Substituted values are YAML-escaped, and `$` is doubled so Compose does not expand agent environment variables. A password input also has a maximum length and, where the manifest sets one, a pattern.

The lockfile entry is written only after the agent reports success. A failed install runs `docker compose down` and keeps volumes. A failed upgrade leaves the running containers as they are. Remove keeps named volumes unless you confirm deleting them. The dashboard refuses a second job for the same app on the same node, and a job that is still open when the agent disconnects, the server restarts, or twenty minutes pass is marked failed.

An upgrade reuses the inputs stored at install. A blank password in an upgrade form keeps the stored secret.

Dry-run and install check that each requested host port is free. A CLI install records `cli-install.json` under the store directory. The dashboard Installed tab does not list that install until you adopt the app. Pass secrets with `--set-file name=path` rather than `--set name=value`.

The server sends the catalog version and a fingerprint of the manifest and Compose file with every job. The agent refuses the job if its own copy differs. Each agent runs one Store job at a time.

Docker installs were not exercised on this development host, which has no Docker daemon.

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

## Out of v1

Remote catalog fetch, unsigned community repos, systemd driver, and real `pct create` provisioning are not included.
