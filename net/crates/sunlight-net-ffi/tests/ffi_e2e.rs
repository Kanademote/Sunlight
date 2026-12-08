use serde_json::Value;
use std::ffi::{CStr, CString};
use std::time::Duration;
use sunlight_net_core::mock_rustdesk_server::{MockRustDeskServer, MockServerOptions};
use sunlight_net_ffi::{
    sunlight_net_client_connect, sunlight_net_client_disconnect, sunlight_net_client_stats,
    sunlight_net_create, sunlight_net_decode_server_config, sunlight_net_destroy,
    sunlight_net_encode_server_config, sunlight_net_get_identity, sunlight_net_host_start,
    sunlight_net_host_status, sunlight_net_host_stop, sunlight_net_probe_nat,
    sunlight_net_query_online_states,
};

#[test]
fn ffi_full_lifecycle_e2e_oss_rustdesk() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let srv = rt
        .block_on(MockRustDeskServer::start(MockServerOptions {
            require_key: true,
            same_intranet: false,
            always_relay: false,
            ..Default::default()
        }))
        .unwrap();

    let raw_cfg = CString::new(
        serde_json::json!({
            "host": srv.rz_addr.to_string(),
            "relay": srv.relay_addr.to_string(),
            "api": "",
            "key": srv.server_pk_b64
        })
        .to_string(),
    )
    .unwrap();
    let mut str_buf = vec![0 as std::os::raw::c_char; 4096];
    unsafe {
        assert_eq!(
            sunlight_net_encode_server_config(raw_cfg.as_ptr(), str_buf.as_mut_ptr(), str_buf.len()),
            0
        );
        let encoded = CStr::from_ptr(str_buf.as_ptr()).to_str().unwrap().to_owned();
        let enc_c = CString::new(encoded).unwrap();
        assert_eq!(
            sunlight_net_decode_server_config(enc_c.as_ptr(), str_buf.as_mut_ptr(), str_buf.len()),
            0
        );
        let dec: Value =
            serde_json::from_str(CStr::from_ptr(str_buf.as_ptr()).to_str().unwrap()).unwrap();
        assert_eq!(dec["host"].as_str().unwrap(), srv.rz_addr.to_string());
        assert_eq!(dec["relay"].as_str().unwrap(), srv.relay_addr.to_string());
        assert_eq!(dec["key"].as_str().unwrap(), srv.server_pk_b64);
    }

    let cfg = serde_json::json!({
        "rendezvous_server": srv.rz_addr.to_string(),
        "nat_test_port": srv.nat_addr.port(),
        "relay_server": srv.relay_addr.to_string(),
        "server_public_key": srv.server_pk_b64,
        "enable_tcp_p2p": true,
        "force_relay": false
    });
    let cfg_c = CString::new(cfg.to_string()).unwrap();

    unsafe {
        let host_ctx = sunlight_net_create(cfg_c.as_ptr());
        assert!(!host_ctx.is_null());
        let client_ctx = sunlight_net_create(cfg_c.as_ptr());
        assert!(!client_ctx.is_null());

        let mut buf = vec![0 as std::os::raw::c_char; 4096];
        assert_eq!(
            sunlight_net_get_identity(host_ctx, buf.as_mut_ptr(), buf.len()),
            0
        );
        let id_val: Value =
            serde_json::from_str(CStr::from_ptr(buf.as_ptr()).to_str().unwrap()).unwrap();
        let peer_id = id_val["id"].as_str().unwrap().to_owned();
        assert!(!id_val["uuid_b64"].as_str().unwrap().is_empty());

        assert_eq!(
            sunlight_net_probe_nat(client_ctx, buf.as_mut_ptr(), buf.len()),
            0
        );

        assert_eq!(sunlight_net_host_start(host_ctx, std::ptr::null()), 0);
        for _ in 0..40 {
            assert_eq!(
                sunlight_net_host_status(host_ctx, buf.as_mut_ptr(), buf.len()),
                0
            );
            let st: Value =
                serde_json::from_str(CStr::from_ptr(buf.as_ptr()).to_str().unwrap()).unwrap();
            if st["rendezvous_connected"].as_bool() == Some(true) {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }

        let online_peers = CString::new(
            serde_json::json!([peer_id.clone(), "000000000"]).to_string(),
        )
        .unwrap();
        assert_eq!(
            sunlight_net_query_online_states(
                client_ctx,
                online_peers.as_ptr(),
                buf.as_mut_ptr(),
                buf.len()
            ),
            0
        );
        let online_val: Value =
            serde_json::from_str(CStr::from_ptr(buf.as_ptr()).to_str().unwrap()).unwrap();
        assert_eq!(online_val["online"].as_array().unwrap().len(), 1);
        assert_eq!(online_val["online"][0].as_str().unwrap(), peer_id);
        assert_eq!(online_val["offline"][0].as_str().unwrap(), "000000000");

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
        assert_eq!(ep["transport_mode"].as_str().unwrap(), "p2p_tcp");

        assert_eq!(
            sunlight_net_client_stats(client_ctx, tunnel_id, buf.as_mut_ptr(), buf.len()),
            0
        );
        assert_eq!(sunlight_net_client_disconnect(client_ctx, tunnel_id), 0);
        assert_eq!(sunlight_net_host_stop(host_ctx), 0);

        sunlight_net_destroy(client_ctx);
        sunlight_net_destroy(host_ctx);
    }

    rt.block_on(srv.shutdown());
}
