---
sidebar_position: 6
title: Install AMUD on Ubuntu 24.04 and 22.04 Without Docker
---

# Install AMUD on Ubuntu 24.04 and 22.04 Without Docker

Use the native installer on a tagged release. The binaries are static musl builds, so they do not depend on the host glibc.

## Install

```bash
sudo AMUD_RELEASE_TAG=vX.Y.Z bash setup-linux.sh
```

The script creates the `amud` user, writes `/etc/amud/amud.env` with mode 0600, and installs systemd units with `MemoryMax=200M`.

## Port 53

Ubuntu runs `systemd-resolved` on port 53. A Store install of Pi-hole or AdGuard Home that asks for DNS port 53 fails the agent port check until you free that port or choose another one.

## Firewall

```bash
sudo ufw allow 8000/tcp
```

## Store

Store installs need Docker Engine and the Compose plugin on the node that runs the agent. Check with `amud-cli store preflight`.

## Upgrade and uninstall

Download the new tagged binaries, verify `SHA256SUMS`, replace `/usr/local/bin/amud-server` and `amud-agent`, then restart the units. To uninstall, stop the units, remove them, and delete `/opt/amud` and `/etc/amud`.
