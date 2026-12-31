---
slug: install-amud-fedora
title: Running AMUD on Fedora With SELinux and Podman
authors: [boubli]
tags: [homelab, selfhosted]
description: firewalld, SELinux labels, and the Podman socket.
---

Fedora installs use the same native script. Open port 8000 in firewalld, and label bind mounts if SELinux is enforcing.

<!-- truncate -->

The agent can use the Podman socket when Docker is not installed. Store installs still need a Compose-compatible command. See the [Fedora guide](/docs/installation/fedora).
