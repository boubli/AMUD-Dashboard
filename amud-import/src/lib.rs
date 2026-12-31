//! Homepage and Homarr import parsers.
//!
//! Kept out of the dashboard binary. `amud-cli import` and, when the
//! `importers` feature is on, the settings page both call this crate.

#[cfg(feature = "parsers")]
mod homarr;
#[cfg(feature = "parsers")]
mod homepage;

#[cfg(feature = "parsers")]
pub use homarr::{parse_homarr_export, HomarrApp};
#[cfg(feature = "parsers")]
pub use homepage::{
    apps_from_docker_labels, import_preview_json, parse_homepage_services_yaml,
    parse_homepage_widgets_yaml, ImportedApp, ImportedWidget,
};

pub const HOMEPAGE_WIDGET_MAP: &[(&str, &str)] = &[
    ("pihole", "pihole"),
    ("adguard", "adguard"),
    ("radarr", "radarr"),
    ("sonarr", "sonarr"),
    ("lidarr", "lidarr"),
    ("readarr", "readarr"),
    ("whisparr", "whisparr"),
    ("prowlarr", "prowlarr"),
    ("bazarr", "bazarr"),
    ("overseerr", "overseerr"),
    ("jellyseerr", "jellyseerr"),
    ("qbittorrent", "qbittorrent"),
    ("transmission", "transmission"),
    ("sabnzbd", "sabnzbd"),
    ("nzbget", "nzbget"),
    ("deluge", "deluge"),
    ("jackett", "jackett"),
    ("tautulli", "tautulli"),
    ("plex", "plex"),
    ("jellyfin", "jellyfin"),
    ("emby", "emby"),
    ("immich", "immich"),
    ("portainer", "portainer"),
    ("traefik", "traefik"),
    ("npm", "nginx_proxy_manager"),
    ("nginxproxy", "nginx_proxy_manager"),
    ("grafana", "grafana"),
    ("netdata", "netdata"),
    ("glances", "glances"),
    ("beszel", "beszel"),
    ("uptimekuma", "uptime_kuma"),
    ("truenas", "truenas"),
    ("unraid", "unraid"),
    ("proxmox", "proxmox"),
    ("proxmoxbackupserver", "proxmox_backup"),
    ("opnsense", "opnsense"),
    ("pfsense", "pfsense"),
    ("unifi", "unifi"),
    ("homeassistant", "homeassistant"),
    ("homeassistant", "homeassistant"),
    ("paperless", "paperless"),
    ("mealie", "mealie"),
    ("nextcloud", "nextcloud"),
    ("gitea", "gitea"),
    ("gitlab", "gitlab"),
    ("jenkins", "jenkins"),
    ("minio", "minio"),
    ("frigate", "frigate"),
    ("tdarr", "tdarr"),
    ("audiobookshelf", "audiobookshelf"),
    ("navidrome", "navidrome"),
    ("komga", "komga"),
    ("photoprism", "photoprism"),
    ("fritzbox", "fritz"),
    ("tailscale", "tailscale"),
    ("crowdsec", "crowdsec"),
    ("authentik", "authentik"),
    ("autobrr", "autobrr"),
    ("gotify", "gotify"),
    ("changedetectionio", "changedetection"),
    ("prometheus", "prometheus"),
    ("openmediavault", "openmediavault"),
    ("omada", "omada"),
    ("mikrotik", "mikrotik"),
    ("freshrss", "freshrss"),
    ("customapi", "custom_api"),
    ("technitium", "technitium"),
    ("blocky", "blocky"),
    ("diskstation", "synology"),
    ("peanut", "peanut"),
    ("cloudflared", "cloudflare_tunnel"),
    ("mylar", "mylar"),
    ("openwrt", "openwrt"),
    ("ntfy", "ntfy"),
    ("headscale", "headscale"),
    ("healthchecks", "healthchecks"),
    ("gatus", "gatus"),
    ("scrutiny", "scrutiny"),
    ("speedtest", "speedtest_tracker"),
    ("speedtesttracker", "speedtest_tracker"),
    ("jdownloader", "jdownloader"),
    ("rutorrent", "rutorrent"),
    ("firefly", "firefly_iii"),
    ("vaultwarden", "vaultwarden"),
    ("maintainerr", "maintainerr"),
    ("calibre-web", "calibre_web"),
    ("forgejo", "forgejo"),
    ("dockge", "dockge"),
    ("netbird", "netbird"),
    ("authelia", "authelia"),
    ("node-red", "node_red"),
    ("zigbee2mqtt", "zigbee2mqtt"),
    ("scrypted", "scrypted"),
    ("kapowarr", "kapowarr"),
    ("huntarr", "huntarr"),
    ("synology", "synology"),
    ("watchtower", "watchtower"),
    ("ombi", "ombi"),
    ("filebrowser", "filebrowser"),
];

/// Homepage `widget.type` to AMUD `integration_type`.
pub fn map_homepage_widget_type(widget_type: &str) -> Option<&'static str> {
    HOMEPAGE_WIDGET_MAP
        .iter()
        .find(|(k, _)| *k == widget_type)
        .map(|(_, v)| *v)
}
