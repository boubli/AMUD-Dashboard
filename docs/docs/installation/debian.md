---
sidebar_position: 7
title: Install AMUD on Debian 12 and 13
---

# Install AMUD on Debian 12 and 13: Native Lightweight Dashboard

The same `setup-linux.sh` flow as Ubuntu applies. Use a tagged release and verify `SHA256SUMS`.

## Raspberry Pi and arm64

Download the `-arm64` assets, or run the installer on the Pi so it selects them. The musl binaries do not need a newer glibc than Debian 12 provides.

## Memory

The systemd units set `MemoryHigh=150M` and `MemoryMax=200M`. Those limits were not measured on a Linux host in the change that added them. Check `VmRSS` in `/proc/<pid>/status` on your machine before treating the cap as proven.
