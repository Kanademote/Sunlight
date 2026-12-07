use serde_json::Value;
use std::ffi::{CStr, CString};
use std::net::{IpAddr, Ipv4Addr};
use std::time::Duration;
use sunlight_net_ffi::{
    sunlight_net_client_connect, sunlight_net_client_disconnect, sunlight_net_client_stats,
    sunlight_net_create, sunlight_net_destroy, sunlight_net_get_identity, sunlight_net_host_start,
    sunlight_net_host_status, sunlight_net_host_stop, sunlight_net_probe_nat,
};
use sunlight_server::{start_server, ServerConfig};

#[test]
fn ffi_full_lifecycle_e2e() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let server = rt
        .block_on(start_server(ServerConfig {
            bind_ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
            rendezvous_port: 0,
            nat_test_port: 0,
            relay_port: 0,
            disable_lan_shortcut: true,
            ..Default::default()
        }))
        .unwrap();

    let cfg = serde_json::json!({
        "rendezvous_server": server.rendezvous_addr.unwrap().to_string(),
        "nat_test_port": server.nat_test_addr.unwrap().port(),
        "relay_server": server.advertised_relay,
        "server_public_key": server.server_pk_b64,
        "enable_udp_p2p": true,
        "enable_tcp_p2p": false
    });
    let cfg_c = CString::new(cfg.to_string()).unwrap();

    unsafe {
        let host_ctx = sunlight_net_create(cfg_c.as_ptr());
        assert!(!host_ctx.is_null());
        let client_ctx = sunlight_net_create(cfg_c.as_ptr());
        assert!(!client_ctx.is_null());

        let mut buf = vec![0 as std::os::raw::c_char; 4096];
        assert_eq!(sunlight_net_get_identity(host_ctx, buf.as_mut_ptr(), buf.len()), 0);
        let id_val: Value =
            serde_json::from_str(CStr::from_ptr(buf.as_ptr()).to_str().unwrap()).unwrap();
        let peer_id = id_val["id"].as_str().unwrap().to_owned();

        assert_eq!(sunlight_net_probe_nat(client_ctx, buf.as_mut_ptr(), buf.len()), 0);

        assert_eq!(sunlight_net_host_start(host_ctx, std::ptr::null()), 0);
        for _ in 0..40 {
            assert_eq!(sunlight_net_host_status(host_ctx, buf.as_mut_ptr(), buf.len()), 0);
            let st: Value =
                serde_json::from_str(CStr::from_ptr(buf.as_ptr()).to_str().unwrap()).unwrap();
            if st["rendezvous_connected"].as_bool() == Some(true) {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }

        let dial_req = CString::new(
            serde_json::json!({ "peer_id": peer_id, "ephemeral": true }).to_string(),
        )
        .unwrap();
        assert_eq!(
            sunlight_net_client_connect(client_ctx, dial_req.as_ptr(), buf.as_mut_ptr(), buf.len()),
            0
        );
        let ep: Value =
            serde_json::from_str(CStr::from_ptr(buf.as_ptr()).to_str().unwrap()).unwrap();
        let tunnel_id = ep["tunnel_id"].as_u64().unwrap();
        assert_eq!(ep["transport_mode"].as_str().unwrap(), "p2p_udp");

        assert_eq!(
            sunlight_net_client_stats(client_ctx, tunnel_id, buf.as_mut_ptr(), buf.len()),
            0
        );
        assert_eq!(sunlight_net_client_disconnect(client_ctx, tunnel_id), 0);
        assert_eq!(sunlight_net_host_stop(host_ctx), 0);

        sunlight_net_destroy(client_ctx);
        sunlight_net_destroy(host_ctx);
    }

    rt.block_on(server.shutdown());
}
