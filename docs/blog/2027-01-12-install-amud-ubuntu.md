---
slug: install-amud-ubuntu
title: Install a Homelab Dashboard on Ubuntu 24.04 Without Docker
authors: [boubli]
tags: [homelab, selfhosted]
description: Native install, first login, and the port 53 caveat.
---

Ubuntu does not need Docker to run the dashboard. Use a tagged release and `setup-linux.sh`.

<!-- truncate -->

The first admin password is printed once in the server log. If you later install Pi-hole from the Store, remember that `systemd-resolved` may already own port 53.

The steps are in the [Ubuntu guide](/docs/installation/ubuntu).
