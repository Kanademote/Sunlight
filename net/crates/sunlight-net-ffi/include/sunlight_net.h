#ifndef SUNLIGHT_NET_H
#define SUNLIGHT_NET_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct SunlightNetContext SunlightNetContext;

/**
 * Create a new Sunlight network runtime context.
 * `config_json` may be NULL or a JSON object matching:
 * {
 *   "identity_path": "/path/to/identity.json",
 *   "rendezvous_server": "host:21116",
 *   "nat_test_port": 21115,
 *   "relay_server": "host:21117",
 *   "server_public_key": "...",
 *   "access_token": "...",
 *   "enable_udp_p2p": true,
 *   "enable_tcp_p2p": true,
 *   "enable_ipv6_p2p": false,
 *   "force_relay": false,
 *   "relay_fallback_delay_ms": 2500,
 *   "connect_timeout_ms": 12000
 * }
 */
SunlightNetContext* sunlight_net_create(const char* config_json);

/**
 * Destroy the Sunlight network runtime context, stopping any active host agent
 * and closing all active client tunnels.
 */
void sunlight_net_destroy(SunlightNetContext* ctx);

/**
 * Write JSON identity info into `out_json`:
 * { "id": "123456789", "formatted_id": "123 456 789", "public_key": "..." }
 * Returns 0 on success, -1 on error.
 */
int sunlight_net_get_identity(SunlightNetContext* ctx, char* out_json, size_t out_cap);

/**
 * Probe NAT type against the configured rendezvous server.
 * Writes `{ "nat_type": "asymmetric" | "symmetric" | "unknown" }`.
 * Returns 0 on success, -1 on error.
 */
int sunlight_net_probe_nat(SunlightNetContext* ctx, char* out_json, size_t out_cap);

/**
 * Start publishing the local Sunshine host via rendezvous / P2P / relay.
 * `host_cfg_json` may be NULL or `{ "target_host": "127.0.0.1", "target_base_port": 47989 }`.
 * Returns 0 on success, -1 on error.
 */
int sunlight_net_host_start(SunlightNetContext* ctx, const char* host_cfg_json);

/**
 * Stop publishing the local Sunshine host.
 * Returns 0 on success, -1 on error.
 */
int sunlight_net_host_stop(SunlightNetContext* ctx);

/**
 * Query local host agent status as JSON:
 * { "running": bool, "rendezvous_connected": bool, "nat_type": "...", "active_peers": 0 }
 */
int sunlight_net_host_status(SunlightNetContext* ctx, char* out_json, size_t out_cap);

/**
 * Dial a remote Sunlight Peer ID and spawn a local loopback bridge.
 * `dial_cfg_json`:
 * { "peer_id": "123456789", "force_relay": null, "ephemeral": true, "token": "" }
 * Writes `TunnelEndpoints` JSON into `out_tunnel_json`.
 * Returns 0 on success, -1 on error.
 */
int sunlight_net_client_connect(
    SunlightNetContext* ctx,
    const char* dial_cfg_json,
    char* out_tunnel_json,
    size_t out_cap
);

/**
 * Close an active client tunnel by `tunnel_id`.
 * Returns 0 on success, -1 on error.
 */
int sunlight_net_client_disconnect(SunlightNetContext* ctx, uint64_t tunnel_id);

/**
 * Query live stats for an active client tunnel as JSON (`TunnelStats`).
 * Returns 0 on success, -1 on error.
 */
int sunlight_net_client_stats(
    SunlightNetContext* ctx,
    uint64_t tunnel_id,
    char* out_json,
    size_t out_cap
);

/**
 * Return the last error message (NUL-terminated, valid until next call on `ctx`).
 */
const char* sunlight_net_last_error(const SunlightNetContext* ctx);

#ifdef __cplusplus
}
#endif

#endif /* SUNLIGHT_NET_H */
