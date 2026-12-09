use anyhow::{anyhow, bail, Result};
use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
use blake2::digest::{consts::U32, KeyInit, Mac};
use blake2::Blake2bMac;
use bytes::{BufMut, BytesMut};
use crypto_box::{
    aead::Aead,
    PublicKey as BoxPublicKey, SalsaBox, SecretKey as BoxSecretKey,
};
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use rand::rngs::OsRng;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use xsalsa20poly1305::XSalsa20Poly1305;

pub const KX_VERSION_LATEST: u32 = 1;
pub const KX_PARAMS_DOMAIN: &[u8] = b"rdkx-params";
const KX_SPLIT_CONTEXT: &[u8] = b"rdkx-spl";
const KX_SPLIT_INITIATOR: u8 = 1;
const KX_SPLIT_RESPONDER: u8 = 2;

pub const SYMMETRIC_KEY_LEN: usize = 32;
pub const NONCE_LEN: usize = 24;
pub const SIGN_PK_LEN: usize = 32;
pub const SIGN_SK_LEN: usize = 64;
pub const BOX_PK_LEN: usize = 32;

#[inline]
pub fn kx_version_for(advertised: u32) -> u32 {
    advertised.min(KX_VERSION_LATEST)
}

#[derive(Clone, Serialize, Deserialize)]
pub struct IdentityKeyPair {
    pub secret_b64: String,
    pub public_b64: String,
}

impl std::fmt::Debug for IdentityKeyPair {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IdentityKeyPair")
            .field("public_b64", &self.public_b64)
            .field("secret_b64", &"<redacted>")
            .finish()
    }
}

impl IdentityKeyPair {
    pub fn generate() -> Self {
        let signing = SigningKey::generate(&mut OsRng);
        let verifying = signing.verifying_key();
        // Store 64-byte libsodium-compatible secret key (32B seed || 32B pubkey)
        let mut full_sk = [0u8; SIGN_SK_LEN];
        full_sk[..32].copy_from_slice(&signing.to_bytes());
        full_sk[32..].copy_from_slice(verifying.as_bytes());
        Self {
            secret_b64: BASE64.encode(full_sk),
            public_b64: BASE64.encode(verifying.as_bytes()),
        }
    }

    pub fn from_secret_b64(secret_b64: &str) -> Result<Self> {
        let raw = BASE64
            .decode(secret_b64.trim())
            .map_err(|e| anyhow!("invalid base64 secret key: {e}"))?;
        let signing = match raw.len() {
            32 => SigningKey::from_bytes(raw.as_slice().try_into()?),
            64 => SigningKey::from_bytes(raw[..32].try_into()?),
            n => bail!("unexpected Ed25519 secret key length: {n}"),
        };
        let verifying = signing.verifying_key();
        let mut full_sk = [0u8; SIGN_SK_LEN];
        full_sk[..32].copy_from_slice(&signing.to_bytes());
        full_sk[32..].copy_from_slice(verifying.as_bytes());
        Ok(Self {
            secret_b64: BASE64.encode(full_sk),
            public_b64: BASE64.encode(verifying.as_bytes()),
        })
    }

    pub fn public_bytes(&self) -> Result<[u8; SIGN_PK_LEN]> {
        let decoded = BASE64
            .decode(self.public_b64.trim())
            .map_err(|e| anyhow!("invalid public key b64: {e}"))?;
        if decoded.len() != SIGN_PK_LEN {
            bail!("invalid Ed25519 public key length: {}", decoded.len());
        }
        let mut pk = [0u8; SIGN_PK_LEN];
        pk.copy_from_slice(&decoded);
        Ok(pk)
    }

    pub fn signing_key(&self) -> Result<SigningKey> {
        let decoded = BASE64
            .decode(self.secret_b64.trim())
            .map_err(|e| anyhow!("invalid secret key b64: {e}"))?;
        if decoded.len() < 32 {
            bail!("invalid secret key length");
        }
        let seed: [u8; 32] = decoded[..32].try_into()?;
        Ok(SigningKey::from_bytes(&seed))
    }

    /// Libsodium `sign::sign(msg, sk)` attached format: `64-byte signature || msg`.
    pub fn sign_attached(&self, msg: &[u8]) -> Result<Vec<u8>> {
        let sk = self.signing_key()?;
        let sig: Signature = sk.sign(msg);
        let mut out = Vec::with_capacity(64 + msg.len());
        out.extend_from_slice(&sig.to_bytes());
        out.extend_from_slice(msg);
        Ok(out)
    }

    /// Libsodium `sign::verify(signed, pk)` attached format.
    pub fn verify_attached(signed: &[u8], pk_bytes: &[u8]) -> Result<Vec<u8>> {
        if signed.len() < 64 {
            bail!("signed payload shorter than 64 bytes");
        }
        if pk_bytes.len() != SIGN_PK_LEN {
            bail!("invalid Ed25519 public key length: {}", pk_bytes.len());
        }
        let pk_arr: [u8; SIGN_PK_LEN] = pk_bytes.try_into()?;
        let vk = VerifyingKey::from_bytes(&pk_arr)
            .map_err(|e| anyhow!("invalid Ed25519 verifying key: {e}"))?;
        let sig_arr: [u8; 64] = signed[..64].try_into()?;
        let sig = Signature::from_bytes(&sig_arr);
        let msg = &signed[64..];
        vk.verify(msg, &sig)
            .map_err(|_| anyhow!("Ed25519 signature verification failed"))?;
        Ok(msg.to_vec())
    }

    pub fn decode_server_pk_b64(pk_b64: &str) -> Result<[u8; SIGN_PK_LEN]> {
        let bytes = BASE64
            .decode(pk_b64.trim())
            .map_err(|e| anyhow!("invalid server public key base64: {e}"))?;
        if bytes.len() != SIGN_PK_LEN {
            bail!(
                "invalid server public key length: expected 32, got {}",
                bytes.len()
            );
        }
        let mut out = [0u8; SIGN_PK_LEN];
        out.copy_from_slice(&bytes);
        Ok(out)
    }
}

pub struct EphemeralKeyPair {
    pub public: [u8; BOX_PK_LEN],
    secret: BoxSecretKey,
}

impl EphemeralKeyPair {
    pub fn generate() -> Self {
        let sk = BoxSecretKey::generate(&mut OsRng);
        let pk = sk.public_key();
        Self {
            public: *pk.as_bytes(),
            secret: sk,
        }
    }

    /// RustDesk `box_::seal(data, &Nonce([0; 24]), &their_pk, &our_sk)`.
    pub fn seal_zero_nonce(&self, their_pk_bytes: &[u8], plaintext: &[u8]) -> Result<Vec<u8>> {
        if their_pk_bytes.len() != BOX_PK_LEN {
            bail!("invalid X25519 public key length: {}", their_pk_bytes.len());
        }
        let pk_arr: [u8; BOX_PK_LEN] = their_pk_bytes.try_into()?;
        let their_pk = BoxPublicKey::from(pk_arr);
        let sbox = SalsaBox::new(&their_pk, &self.secret);
        let nonce = [0u8; NONCE_LEN];
        sbox.encrypt((&nonce).into(), plaintext)
            .map_err(|_| anyhow!("SalsaBox encryption failed"))
    }

    /// RustDesk `box_::open(ciphertext, &Nonce([0; 24]), &their_pk, &our_sk)`.
    pub fn open_zero_nonce(&self, their_pk_bytes: &[u8], ciphertext: &[u8]) -> Result<Vec<u8>> {
        if their_pk_bytes.len() != BOX_PK_LEN {
            bail!("invalid X25519 public key length: {}", their_pk_bytes.len());
        }
        let pk_arr: [u8; BOX_PK_LEN] = their_pk_bytes.try_into()?;
        let their_pk = BoxPublicKey::from(pk_arr);
        let sbox = SalsaBox::new(&their_pk, &self.secret);
        let nonce = [0u8; NONCE_LEN];
        sbox.decrypt((&nonce).into(), ciphertext)
            .map_err(|_| anyhow!("SalsaBox decryption failed"))
    }
}

pub struct KxTranscript<'a> {
    pub initiator_pk: &'a [u8],
    pub responder_pk: &'a [u8],
    pub advertised: u32,
    pub picked: u32,
}

pub fn random_symmetric_key() -> [u8; SYMMETRIC_KEY_LEN] {
    let mut k = [0u8; SYMMETRIC_KEY_LEN];
    OsRng.fill_bytes(&mut k);
    k
}

/// Wire-compatible RustDesk `Encrypt` (`XSalsa20-Poly1305` with optional KX v1 BLAKE2b split keys).
#[derive(Clone)]
pub struct StreamCipher {
    send_key: [u8; SYMMETRIC_KEY_LEN],
    recv_key: [u8; SYMMETRIC_KEY_LEN],
    send_seq: u64,
    recv_seq: u64,
}

impl StreamCipher {
    pub fn new_v0(key: [u8; SYMMETRIC_KEY_LEN]) -> Self {
        Self {
            send_key: key,
            recv_key: key,
            send_seq: 0,
            recv_seq: 0,
        }
    }

    pub fn new_v1_split(
        key: [u8; SYMMETRIC_KEY_LEN],
        is_initiator: bool,
        t: &KxTranscript<'_>,
    ) -> Result<Self> {
        let initiator = Self::derive_subkey(&key, KX_SPLIT_INITIATOR, t)?;
        let responder = Self::derive_subkey(&key, KX_SPLIT_RESPONDER, t)?;
        Ok(if is_initiator {
            Self {
                send_key: initiator,
                recv_key: responder,
                send_seq: 0,
                recv_seq: 0,
            }
        } else {
            Self {
                send_key: responder,
                recv_key: initiator,
                send_seq: 0,
                recv_seq: 0,
            }
        })
    }

    pub fn from_negotiated(
        key: [u8; SYMMETRIC_KEY_LEN],
        is_initiator: bool,
        t: &KxTranscript<'_>,
    ) -> Result<Self> {
        if t.picked == 0 {
            Ok(Self::new_v0(key))
        } else {
            Self::new_v1_split(key, is_initiator, t)
        }
    }

    fn derive_subkey(
        key: &[u8; SYMMETRIC_KEY_LEN],
        direction: u8,
        t: &KxTranscript<'_>,
    ) -> Result<[u8; SYMMETRIC_KEY_LEN]> {
        if t.initiator_pk.len() != BOX_PK_LEN || t.responder_pk.len() != BOX_PK_LEN {
            bail!("KX transcript public key must be 32 bytes");
        }
        let mut h = <Blake2bMac<U32> as KeyInit>::new_from_slice(key)
            .map_err(|_| anyhow!("BLAKE2b key init failed"))?;
        Mac::update(&mut h, KX_SPLIT_CONTEXT);
        Mac::update(&mut h, &[direction]);
        Mac::update(&mut h, &t.advertised.to_le_bytes());
        Mac::update(&mut h, &t.picked.to_le_bytes());
        Mac::update(&mut h, t.initiator_pk);
        Mac::update(&mut h, t.responder_pk);
        let out = Mac::finalize(h).into_bytes();
        let mut sub = [0u8; SYMMETRIC_KEY_LEN];
        sub.copy_from_slice(&out);
        Ok(sub)
    }

    #[inline]
    fn make_nonce(seq: u64) -> [u8; NONCE_LEN] {
        let mut nonce = [0u8; NONCE_LEN];
        nonce[..8].copy_from_slice(&seq.to_le_bytes());
        nonce
    }

    pub fn encrypt(&mut self, plaintext: &[u8]) -> Result<Vec<u8>> {
        self.send_seq += 1;
        let cipher = XSalsa20Poly1305::new((&self.send_key).into());
        encrypt_with_cipher(&cipher, self.send_seq, plaintext)
    }

    /// Mirrors RustDesk `Encrypt::dec`: frames of length `<= 1` (e.g. empty keepalives) pass unencrypted.
    pub fn decrypt(&mut self, buf: &mut BytesMut) -> Result<()> {
        if buf.len() <= 1 {
            return Ok(());
        }
        self.recv_seq += 1;
        let cipher = XSalsa20Poly1305::new((&self.recv_key).into());
        decrypt_with_cipher(&cipher, self.recv_seq, buf)
    }

    /// Split into independent full-duplex encrypter and decrypter halves preserving sequence counters.
    pub fn into_split(self) -> (StreamEncrypter, StreamDecrypter) {
        (
            StreamEncrypter {
                cipher: XSalsa20Poly1305::new((&self.send_key).into()),
                seq: self.send_seq,
            },
            StreamDecrypter {
                cipher: XSalsa20Poly1305::new((&self.recv_key).into()),
                seq: self.recv_seq,
            },
        )
    }
}

/// Send half of a split `StreamCipher` for concurrent full-duplex framed streams.
pub struct StreamEncrypter {
    cipher: XSalsa20Poly1305,
    seq: u64,
}

impl StreamEncrypter {
    pub fn encrypt(&mut self, plaintext: &[u8]) -> Result<Vec<u8>> {
        self.seq += 1;
        encrypt_with_cipher(&self.cipher, self.seq, plaintext)
    }
}

/// Receive half of a split `StreamCipher` for concurrent full-duplex framed streams.
pub struct StreamDecrypter {
    cipher: XSalsa20Poly1305,
    seq: u64,
}

impl StreamDecrypter {
    /// Mirrors RustDesk `Encrypt::dec`: frames of length `<= 1` pass unencrypted.
    pub fn decrypt(&mut self, buf: &mut BytesMut) -> Result<()> {
        if buf.len() <= 1 {
            return Ok(());
        }
        self.seq += 1;
        decrypt_with_cipher(&self.cipher, self.seq, buf)
    }
}

#[inline]
fn encrypt_with_cipher(cipher: &XSalsa20Poly1305, seq: u64, plaintext: &[u8]) -> Result<Vec<u8>> {
    let nonce = StreamCipher::make_nonce(seq);
    cipher
        .encrypt((&nonce).into(), plaintext)
        .map_err(|_| anyhow!("XSalsa20Poly1305 encryption failed"))
}

#[inline]
fn decrypt_with_cipher(
    cipher: &XSalsa20Poly1305,
    seq: u64,
    buf: &mut BytesMut,
) -> Result<()> {
    let nonce = StreamCipher::make_nonce(seq);
    let plain = cipher
        .decrypt((&nonce).into(), &buf[..])
        .map_err(|_| anyhow!("XSalsa20Poly1305 decryption failed"))?;
    buf.clear();
    buf.put_slice(&plain);
    Ok(())
}

const REPLAY_WORDS: usize = 32;
const REPLAY_WINDOW: u64 = (REPLAY_WORDS as u64) * 64; // 2048 packets

/// Independent per-datagram AEAD cipher with explicit sequence nonce and 2048-packet anti-replay window.
/// Used on Sunlight's Dual-Plane UDP path so out-of-order/dropped video/audio packets never break decryption.
pub struct DatagramCipher {
    send_cipher: XSalsa20Poly1305,
    recv_cipher: XSalsa20Poly1305,
    send_prefix: [u8; 8],
    recv_prefix: [u8; 8],
    send_seq: u64,
    highest_recv_seq: u64,
    replay_bitmap: [u64; REPLAY_WORDS],
}

impl DatagramCipher {
    pub fn new(
        master_key: [u8; SYMMETRIC_KEY_LEN],
        is_initiator: bool,
        transcript: &KxTranscript<'_>,
    ) -> Result<Self> {
        let sc = StreamCipher::new_v1_split(master_key, is_initiator, transcript)?;
        let (send_prefix, recv_prefix) = if is_initiator {
            (*b"SUNL-I2R", *b"SUNL-R2I")
        } else {
            (*b"SUNL-R2I", *b"SUNL-I2R")
        };
        Ok(Self {
            send_cipher: XSalsa20Poly1305::new((&sc.send_key).into()),
            recv_cipher: XSalsa20Poly1305::new((&sc.recv_key).into()),
            send_prefix,
            recv_prefix,
            send_seq: 0,
            highest_recv_seq: 0,
            replay_bitmap: [0u64; REPLAY_WORDS],
        })
    }

    #[inline]
    fn build_nonce(prefix: &[u8; 8], pkt_type: u8, seq: u64) -> [u8; NONCE_LEN] {
        let mut nonce = [0u8; NONCE_LEN];
        nonce[..8].copy_from_slice(prefix);
        nonce[8] = pkt_type;
        nonce[16..24].copy_from_slice(&seq.to_le_bytes());
        nonce
    }

    pub fn encrypt_datagram(&mut self, pkt_type: u8, plaintext: &[u8]) -> Result<(u64, Vec<u8>)> {
        self.send_seq = self.send_seq.wrapping_add(1);
        let seq = self.send_seq;
        let nonce = Self::build_nonce(&self.send_prefix, pkt_type, seq);
        let ciphertext = self
            .send_cipher
            .encrypt((&nonce).into(), plaintext)
            .map_err(|_| anyhow!("datagram encrypt failed"))?;
        Ok((seq, ciphertext))
    }

    pub fn decrypt_datagram(
        &mut self,
        pkt_type: u8,
        seq: u64,
        ciphertext: &[u8],
    ) -> Result<Vec<u8>> {
        if seq == 0 {
            bail!("zero datagram sequence");
        }
        // Check sliding anti-replay window before authenticating; commit window only after AEAD verify.
        if seq <= self.highest_recv_seq {
            let diff = self.highest_recv_seq - seq;
            if diff >= REPLAY_WINDOW {
                bail!("stale datagram seq={seq}");
            }
            let word = (diff / 64) as usize;
            let bit = (diff % 64) as u32;
            if ((self.replay_bitmap[word] >> bit) & 1) != 0 {
                bail!("replayed datagram seq={seq}");
            }
        }
        let nonce = Self::build_nonce(&self.recv_prefix, pkt_type, seq);
        let plaintext = self
            .recv_cipher
            .decrypt((&nonce).into(), ciphertext)
            .map_err(|_| anyhow!("datagram decrypt failed (seq={seq})"))?;

        if seq > self.highest_recv_seq {
            let shift = seq - self.highest_recv_seq;
            if shift >= REPLAY_WINDOW {
                self.replay_bitmap = [0u64; REPLAY_WORDS];
            } else {
                let word_shift = (shift / 64) as usize;
                let bit_shift = (shift % 64) as u32;
                let mut next = [0u64; REPLAY_WORDS];
                for (i, slot) in next.iter_mut().enumerate().skip(word_shift) {
                    let mut val = self.replay_bitmap[i - word_shift] << bit_shift;
                    if bit_shift > 0 && i > word_shift {
                        val |= self.replay_bitmap[i - word_shift - 1] >> (64 - bit_shift);
                    }
                    *slot = val;
                }
                self.replay_bitmap = next;
            }
            self.replay_bitmap[0] |= 1;
            self.highest_recv_seq = seq;
        } else {
            let diff = self.highest_recv_seq - seq;
            let word = (diff / 64) as usize;
            let bit = (diff % 64) as u32;
            self.replay_bitmap[word] |= 1u64 << bit;
        }

        Ok(plaintext)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ed25519_sign_and_verify_attached() {
        let id = IdentityKeyPair::generate();
        let pk = id.public_bytes().unwrap();
        let signed = id.sign_attached(b"hello sunlight").unwrap();
        assert_eq!(signed.len(), 64 + b"hello sunlight".len());
        let verified = IdentityKeyPair::verify_attached(&signed, &pk).unwrap();
        assert_eq!(&verified, b"hello sunlight");
    }

    #[test]
    fn salsa_box_and_kx_v1_split_stream() {
        let host_eph = EphemeralKeyPair::generate();
        let client_eph = EphemeralKeyPair::generate();
        let sym = random_symmetric_key();

        let sealed = client_eph.seal_zero_nonce(&host_eph.public, &sym).unwrap();
        let opened = host_eph.open_zero_nonce(&client_eph.public, &sealed).unwrap();
        assert_eq!(&opened, &sym);

        let transcript = KxTranscript {
            initiator_pk: &client_eph.public,
            responder_pk: &host_eph.public,
            advertised: KX_VERSION_LATEST,
            picked: KX_VERSION_LATEST,
        };
        let mut client = StreamCipher::new_v1_split(sym, true, &transcript).unwrap();
        let mut host = StreamCipher::new_v1_split(sym, false, &transcript).unwrap();

        let ct = client.encrypt(b"ping").unwrap();
        let mut buf = BytesMut::from(&ct[..]);
        host.decrypt(&mut buf).unwrap();
        assert_eq!(&buf[..], b"ping");

        // Role mismatch must fail
        let mut wrong = StreamCipher::new_v1_split(sym, true, &transcript).unwrap();
        let mut buf2 = BytesMut::from(&ct[..]);
        assert!(wrong.decrypt(&mut buf2).is_err());
    }

    #[test]
    fn datagram_cipher_out_of_order_and_replay() {
        let a = EphemeralKeyPair::generate();
        let b = EphemeralKeyPair::generate();
        let sym = random_symmetric_key();
        let t = KxTranscript {
            initiator_pk: &a.public,
            responder_pk: &b.public,
            advertised: 1,
            picked: 1,
        };
        let mut tx = DatagramCipher::new(sym, true, &t).unwrap();
        let mut rx = DatagramCipher::new(sym, false, &t).unwrap();

        let (s1, c1) = tx.encrypt_datagram(0x22, b"pkt1").unwrap();
        let (s2, c2) = tx.encrypt_datagram(0x22, b"pkt2").unwrap();
        let (s3, c3) = tx.encrypt_datagram(0x22, b"pkt3").unwrap();

        // Deliver out of order: 3, 1, 2
        assert_eq!(rx.decrypt_datagram(0x22, s3, &c3).unwrap(), b"pkt3");
        assert_eq!(rx.decrypt_datagram(0x22, s1, &c1).unwrap(), b"pkt1");
        assert_eq!(rx.decrypt_datagram(0x22, s2, &c2).unwrap(), b"pkt2");
        // Replay of s2 must fail
        assert!(rx.decrypt_datagram(0x22, s2, &c2).is_err());

        // Deep reorder within 2048-packet window must succeed
        let mut pkts = Vec::new();
        for i in 0..1000u32 {
            pkts.push(tx.encrypt_datagram(0x22, &i.to_le_bytes()).unwrap());
        }
        let (last_seq, last_ct) = pkts.last().unwrap().clone();
        assert_eq!(rx.decrypt_datagram(0x22, last_seq, &last_ct).unwrap(), 999u32.to_le_bytes());
        let (early_seq, early_ct) = pkts[0].clone();
        assert_eq!(rx.decrypt_datagram(0x22, early_seq, &early_ct).unwrap(), 0u32.to_le_bytes());
        assert!(rx.decrypt_datagram(0x22, early_seq, &early_ct).is_err());
    }
}
