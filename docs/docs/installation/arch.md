---
sidebar_position: 9
title: Install AMUD on Arch Linux
---

# Install AMUD on Arch Linux as a systemd Service

Install `curl`, `tar`, and `openssl`, then run `setup-linux.sh` from a tagged release. Arch uses `/usr/sbin/nologin` on some images and `/sbin/nologin` on others; the installer falls back to `adduser` if `useradd` is missing.

Upgrade by replacing the verified binaries and restarting `amud-server` and `amud-agent`. There is no pacman package yet.
