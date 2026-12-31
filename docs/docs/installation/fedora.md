---
sidebar_position: 8
title: Install AMUD on Fedora
---

# Install AMUD on Fedora: SELinux, firewalld and Podman

Run `setup-linux.sh` from a tagged release. The agent looks for the Docker socket, then `/run/podman/podman.sock`.

## SELinux

If you bind-mount a host path into a container, add the `:z` or `:Z` label. The dashboard itself reads `/opt/amud`.

## firewalld

```bash
sudo firewall-cmd --add-port=8000/tcp --permanent
sudo firewall-cmd --reload
```

## Port 53

`systemd-resolved` may already own port 53. The Store dry-run reports a port that is already in use.

## Podman

Set `AMUD_DOCKER_SOCK=/run/podman/podman.sock` if auto-detection does not see the socket. Store installs still need a Compose-compatible CLI.
