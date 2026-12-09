pub mod protos {
    include!(concat!(env!("OUT_DIR"), "/protos/mod.rs"));
}

pub mod addr_mangle;
pub mod bytes_codec;
pub mod crypto;
pub mod frame;

pub use addr_mangle::{try_into_v4, AddrMangle};
pub use bytes_codec::{BytesCodec, MAX_FRAME_LENGTH};
pub use crypto::{
    kx_version_for, random_symmetric_key, DatagramCipher, EphemeralKeyPair, IdentityKeyPair,
    KxTranscript, StreamCipher, StreamDecrypter, StreamEncrypter, KX_PARAMS_DOMAIN,
    KX_VERSION_LATEST,
};

pub fn check_relay_uuid(uuid: &str) -> bool {
    !uuid.is_empty()
        && uuid.len() <= 128
        && uuid
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}
pub use frame::{
    ServiceKind, TunnelFrame, UdpChannel, UdpPacketHeader, UdpPacketType, UDP_HEADER_LEN,
    UDP_PACKET_MAGIC,
};
pub use protos::peer_handshake;
pub use protos::rendezvous;
