---
sidebar_position: 8
title: AMUD Core and Optional Plugins
---

# AMUD Core and Optional Plugins

The default `cargo build` is lean. Optional code is behind Cargo features and is off unless you enable it.

| Feature | What it adds |
| --- | --- |
| `rss` | Feed parsing and discovery |
| `integrations-extra` | Long-tail integrations, homelab cards, Fritz!Box, custom API, calendar widgets |
| `media` | Plex and Jellyfin session polling and poster proxy |
| `smart-home` | Home Assistant polling |
| `auth-ldap` | LDAP sign-in |
| `auth-oidc` | OpenID Connect sign-in |
| `importers` | Settings-page Homepage and Homarr import |
| `self-update` | In-app update on native installs |
| `full` | All of the server features above |

Release binaries are built with `--features full`. The Docker image enables the same set except `self-update`.

The agent `store` feature links the Store drivers. A telemetry-only agent is built without it.

Homepage and Homarr files can be imported with `amud-cli import` even when the server was built without `importers`.

`scripts/pack-assets.sh` writes logo and theme archives. The shipped UI still includes the full logo and theme set.

Memory cost per feature was not remeasured on Linux in this change.
