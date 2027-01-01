# AMUD Store catalog schema (v1)

Each pinned app lives in `store-catalog/<id>/` with a `manifest.toml` and any local templates referenced by that manifest.

Community recipes from the CasaOS AppStore are not stored in this catalog. The server converts a reviewed Compose file into an in-memory manifest, the admin confirms images, ports, volumes, secrets, and the rendered Compose, and the agent pins image tags to digests at install time. Local pinned packages still use the rules below and win when the same app exists here.

## `manifest.toml`

| Field | Type | Notes |
| --- | --- | --- |
| `schema_version` | integer | Must be `1` |
| `id` | string | Directory name, `[a-z0-9-]+` |
| `name` | string | Display name |
| `version` | string | Catalog package version |
| `category` | string | Store grouping |
| `icon` | string | `/static/logos/...` or `http(s)` URL |
| `description` | string | Short summary |
| `targets` | string[] | `docker`, `proxmox_lxc`, `local_binary` |

### `[[inputs]]`

| Field | Type | Notes |
| --- | --- | --- |
| `id` | string | Template key |
| `label` | string | GUI / CLI prompt |
| `type` | string | `string`, `password`, `port`, `bool`, `select` |
| `required` | bool | Default `false` |
| `default` | string | Optional |
| `advanced` | bool | Hidden unless Advanced mode |
| `options` | string[] | Required for `select` |

### `[healthcheck]`

- `url` — template, usually `http://127.0.0.1:{{web_port}}/`
- `expect_status` — HTTP status, default `200`

### `[integration]`

How AMUD can register a dashboard card after install, or adopt a running instance:

- `integration_type` — existing AMUD type (`pihole`, `adguard`, `uptime_kuma`, …)
- `url` — template
- `api_key_input` — input id used as the card secret
- `api_key_template` — optional; if set, rendered instead of a single input (for `user:pass`)

### `[[sources]]`

Pinned artifacts only. Remote `curl | bash` is rejected.

- `kind` — `image` or `file`
- `ref` — image name with tag, or relative file path
- `digest` — `sha256:...` for images
- `checksum` — sha256 hex for files

### `[docker]`

- `compose` — relative compose template path

Templates substitute `{{input_id}}` and `{{id}}`. Password values are redacted in dry-run output and logs.
