---
slug: amud-store-homelab-apps
title: AMUD Store Installs Pi-hole, AdGuard Home and Uptime Kuma
authors: [boubli]
tags: [homelab, docker]
description: Catalog manifests, pinned images, dry-run, live logs, and adopt.
---

The Store installs catalog apps through the agent. The dashboard does not run Docker itself.

<!-- truncate -->

Each manifest pins an image digest. Dry-run shows the Compose file with secrets redacted and checks that the host ports are free. Install logs stream in the GUI. Adopt registers a service that is already running.

Details are in the [Store guide](/docs/store).
