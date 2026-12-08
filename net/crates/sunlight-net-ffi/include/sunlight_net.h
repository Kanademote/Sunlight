#ifndef SUNLIGHT_NET_H
#define SUNLIGHT_NET_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct SunlightNetContext SunlightNetContext;

/**
 * Create a new Sunlight network runtime context speaking native open-source RustDesk hbbs/hbbr.
 * `config_json` may be NULL or a JSON object matching:
 * {
 *   "identity_path": "/path/to/identity.json",
 *   "rendezvous_server": "host:21116",
 *   "nat_test_port": 0,
 *   "relay_server": "host:21117",
 *   "server_public_key": "...",
 *   "enable_tcp_p2p": true,
 *   "force_relay": false,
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
 * { "id": "123456789", "formatted_id": "123 456 789", "uuid_b64": "...", "public_key": "..." }
 * Returns 0 on success, -1 on error.
 */
int sunlight_net_get_identity(SunlightNetContext* ctx, char* out_json, size_t out_cap);

/**
 * Encode `{"host":...,"relay":...,"api":"","key":...}` JSON into a RustDesk-compatible
 * reversed URL-safe Base64 share string for one-click clipboard export.
 * Returns 0 on success, -1 on error.
 */
int sunlight_net_encode_server_config(const char* config_json, char* out_str, size_t out_cap);

/**
 * Decode an official RustDesk clipboard server configuration string (or plain JSON)
 * into normalized JSON `{"host":...,"relay":...,"api":...,"key":...}`.
 * Returns 0 on success, -1 on error.
 */
int sunlight_net_decode_server_config(const char* encoded_str, char* out_json, size_t out_cap);

/**
 * Probe NAT type against the configured rendezvous server.
 * Writes `{ "nat_type": "asymmetric" | "symmetric" | "unknown" }`.
 * Returns 0 on success, -1 on error.
 */
int sunlight_net_probe_nat(SunlightNetContext* ctx, char* out_json, size_t out_cap);

/**
 * Query online states for peer IDs on `hbbs` (NAT/online port `rz_port - 1` or `nat_test_port`).
 * `peers_json`: JSON array of peer ID strings, e.g. `["123456789","987654321"]`.
 * Writes `{ "online": [...], "offline": [...] }`.
 * Returns 0 on success, -1 on error.
 */
int sunlight_net_query_online_states(
    SunlightNetContext* ctx,
    const char* peers_json,
    char* out_json,
    size_t out_cap
);

/**
 * Start publishing the local Sunshine host via rendezvous / P2P TCP / hbbr relay.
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
 * { "peer_id": "123456789", "token": "<optional bearer token>", "force_relay": null, "ephemeral": true }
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
