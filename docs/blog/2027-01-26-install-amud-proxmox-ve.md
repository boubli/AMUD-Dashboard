---
slug: install-amud-proxmox-ve
title: A Proxmox VE Dashboard in One LXC
authors: [boubli]
tags: [proxmox, homelab]
description: Tagged installer, host agent, and container memory.
---

The Proxmox installer creates a Debian 12 LXC and puts the agent on the host.

<!-- truncate -->

Download the installer from a release tag. It refuses to destroy an existing container id and stops if it cannot resolve the release. The guest is allocated 256 MiB. That is not a measured RSS figure.

See the [Proxmox guide](/docs/installation/proxmox).
