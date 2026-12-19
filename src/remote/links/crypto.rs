//! Private pilot only. Bind proofs and ciphertexts to the full invitation,
//! including the fragment, the guest key and the guest's self-reported name.
use super::{Kind, files::Meta};
use crate::Result;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use curve25519_dalek::{montgomery::MontgomeryPoint, traits::IsIdentity};
use ring::{
    aead, hkdf, hmac,
    rand::{SecureRandom, SystemRandom},
};
use zeroize::Zeroizing;

const BAD_KEY: &str = "invalid Pair link key";
const BAD_PROOF: &str = "Pair link key confirmation failed";
const BAD_BOX: &str = "invalid or unauthenticated Pair link message";
const MAX_TEXT: usize = 4096;
pub(super) const HEADER: usize = aead::NONCE_LEN + 16; // 96-bit IV followed by the GCM tag

fn random(bytes: &mut [u8]) -> Result {
    SystemRandom::new()
        .fill(bytes)
        .map_err(|_| "randomness unavailable".into())
}

pub(super) fn generate() -> Result<(String, String)> {
    let mut secret = Zeroizing::new([0; 32]);
    random(&mut secret[..])?;
    let public = MontgomeryPoint::mul_base_clamped(*secret);
    Ok((B64.encode(&secret[..]), B64.encode(public.as_bytes())))
}

pub(super) fn file_id() -> Result<String> {
    let mut id = [0; 32];
    random(&mut id)?;
    Ok(B64.encode(id))
}

// NO_PAD also rejects nonzero trailing bits. A 32-byte opaque capability
// uses the same encoding as a key, but need not be a curve point.
fn decode(value: &str) -> Result<Zeroizing<[u8; 32]>> {
    let mut bytes = Zeroizing::new([0; 32]);
    if value.len() != 43 || B64.decode_slice(value, &mut bytes[..]) != Ok(32) {
        return Err(BAD_KEY.into());
    }
    Ok(bytes)
}

pub(super) fn key(value: &str) -> bool {
    decode(value).is_ok()
}

fn peer_point(value: &str) -> Result<MontgomeryPoint> {
    let bytes = decode(value)?;
    // A room has one spelling per public key. Reject aliases that would
    // normally be masked or reduced modulo 2^255 - 19 by X25519.
    let mut modulus = [0xff; 32];
    modulus[0] = 0xed;
    modulus[31] = 0x7f;
    if bytes.iter().rev().ge(modulus.iter().rev()) {
        return Err(BAD_KEY.into());
    }
    Ok(MontgomeryPoint(*bytes))
}

fn role(side: &str) -> Result<&'static str> {
    match side {
        "starter" => Ok("starter"),
        "guest" => Ok("guest"),
        _ => Err("invalid Pair link role".into()),
    }
}

pub(super) struct Channel {
    side: &'static str,
    binding: Zeroizing<Vec<u8>>,
    prk: hkdf::Prk,
}

impl Channel {
    /// The caller checks the origin and extracts starter_key from the URL.
    pub(super) fn new(
        url: &str,
        side: &str,
        secret: &str,
        starter_key: &str,
        guest_key: &str,
        guest_name: &str,
    ) -> Result<Self> {
        let side = role(side)?;
        if guest_name.len() > 32
            || !guest_name
                .as_bytes()
                .first()
                .is_some_and(u8::is_ascii_alphanumeric)
            || !guest_name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b" ._-".contains(&c))
        {
            return Err("invalid Pair link guest name".into());
        }
        let (local, peer) = if side == "starter" {
            (starter_key, guest_key)
        } else {
            (guest_key, starter_key)
        };
        let secret = decode(secret)?;
        if local == peer
            || B64.encode(MontgomeryPoint::mul_base_clamped(*secret).as_bytes()) != local
        {
            return Err(BAD_KEY.into());
        }
        let shared = Zeroizing::new(peer_point(peer)?.mul_clamped(*secret));
        // A low-order peer would give a publicly known all-zero secret.
        if shared.is_identity() {
            return Err(BAD_KEY.into());
        }
        let binding = Zeroizing::new(
            serde_json::to_vec(&("pair-link-v2", url, guest_key, guest_name))
                .map_err(|_| BAD_KEY)?,
        );
        let prk = hkdf::Salt::new(hkdf::HKDF_SHA256, &binding).extract(shared.as_bytes());
        Ok(Self { side, binding, prk })
    }

    fn confirmation(&self, side: &str) -> Result<hmac::Key> {
        let info = [b"confirm/".as_slice(), role(side)?.as_bytes()];
        Ok(self
            .prk
            .expand(&info, hmac::HMAC_SHA256)
            .map_err(|_| BAD_KEY)?
            .into())
    }

    pub(super) fn proof(&self) -> Result<String> {
        let tag = hmac::sign(&self.confirmation(self.side)?, &self.binding);
        Ok(B64.encode(tag.as_ref()))
    }

    pub(super) fn verify(&self, side: &str, proof: &str) -> Result {
        let tag = decode(proof).map_err(|_| BAD_PROOF)?;
        hmac::verify(&self.confirmation(side)?, &self.binding, &tag[..])
            .map_err(|_| BAD_PROOF.into())
    }

    // What a side's agent has been shown: these ciphertexts, in this order.
    // The relay stores the tag and cannot make one.
    fn shown(&self, side: &str, hashes: &[String]) -> Result<(hmac::Key, Vec<u8>)> {
        let info = [b"read/".as_slice(), role(side)?.as_bytes()];
        let key = self.prk.expand(&info, hmac::HMAC_SHA256).map_err(|_| BAD_KEY)?;
        let mut data = self.binding.to_vec();
        data.extend(serde_json::to_vec(hashes).map_err(|_| BAD_KEY)?);
        Ok((key.into(), data))
    }

    pub(super) fn receipt(&self, hashes: &[String]) -> Result<String> {
        let (key, data) = self.shown(self.side, hashes)?;
        Ok(B64.encode(hmac::sign(&key, &data).as_ref()))
    }

    pub(super) fn verify_receipt(&self, side: &str, hashes: &[String], receipt: &str) -> Result {
        let tag = decode(receipt).map_err(|_| BAD_PROOF)?;
        let (key, data) = self.shown(side, hashes)?;
        hmac::verify(&key, &data, &tag[..]).map_err(|_| BAD_PROOF.into())
    }

    fn cipher(&self, info: &[&[u8]], aad: Vec<u8>) -> Result<Cipher> {
        let key = self
            .prk
            .expand(info, &aead::AES_256_GCM)
            .map_err(|_| BAD_KEY)?;
        Ok(Cipher {
            key: aead::LessSafeKey::new(key.into()),
            aad: aead::Aad::from(aad),
        })
    }

    fn message(&self, side: &str, index: usize, kind: Kind) -> Result<Cipher> {
        if index >= super::MAX_MESSAGES {
            return Err(BAD_BOX.into());
        }
        let info = [b"message/".as_slice(), role(side)?.as_bytes()];
        // Preserve the original text format. The relay cannot change the
        // interpretation of a box by adding or removing its kind.
        let aad = match kind {
            Kind::Text => serde_json::to_vec(&(side, index)),
            Kind::File => serde_json::to_vec(&("file-msg", side, index)),
        }
        .map_err(|_| BAD_BOX)?;
        self.cipher(&info, aad)
    }

    fn file(&self, side: &str, id: &str) -> Result<Cipher> {
        if !key(id) {
            return Err(BAD_KEY.into());
        }
        let info = [
            b"file/".as_slice(),
            role(side)?.as_bytes(),
            b"/",
            id.as_bytes(),
        ];
        let aad = serde_json::to_vec(&("pair-file-v1", side, id)).map_err(|_| BAD_BOX)?;
        self.cipher(&info, aad)
    }

    pub(super) fn seal(&self, index: usize, text: &str) -> Result<String> {
        self.encrypt(index, text, nonce()?)
    }

    fn encrypt(&self, index: usize, text: &str, iv: [u8; aead::NONCE_LEN]) -> Result<String> {
        if text.len() > MAX_TEXT || text.trim().is_empty() {
            return Err("supply a nonblank message of at most 4096 bytes".into());
        }
        let cipher = self.message(self.side, index, Kind::Text)?;
        Ok(B64.encode(cipher.seal(text.as_bytes(), iv)?))
    }

    pub(super) fn open(&self, side: &str, index: usize, encoded: &str) -> Result<String> {
        let bytes = self.message(side, index, Kind::Text)?.open_box(encoded)?;
        std::str::from_utf8(&bytes[HEADER..])
            .map(str::to_owned)
            .map_err(|_| BAD_BOX.into())
    }

    pub(super) fn seal_file_meta(&self, index: usize, meta: &Meta) -> Result<String> {
        let data = Zeroizing::new(serde_json::to_vec(meta).map_err(|_| BAD_BOX)?);
        if data.len() > MAX_TEXT {
            return Err("file metadata exceeds 4096 bytes. Use a shorter note".into());
        }
        let cipher = self.message(self.side, index, Kind::File)?;
        Ok(B64.encode(cipher.seal(&data, nonce()?)?))
    }

    pub(super) fn open_file_meta(&self, side: &str, index: usize, encoded: &str) -> Result<Meta> {
        let bytes = self.message(side, index, Kind::File)?.open_box(encoded)?;
        serde_json::from_slice(&bytes[HEADER..]).map_err(|_| BAD_BOX.into())
    }

    pub(super) fn seal_file(&self, id: &str, data: &[u8]) -> Result<Vec<u8>> {
        self.file(self.side, id)?.seal(data, nonce()?)
    }

    pub(super) fn open_file<'a>(
        &self,
        side: &str,
        id: &str,
        bytes: &'a mut [u8],
    ) -> Result<&'a [u8]> {
        self.file(side, id)?.open(bytes)
    }
}

fn nonce() -> Result<[u8; aead::NONCE_LEN]> {
    let mut iv = [0; aead::NONCE_LEN];
    random(&mut iv)?;
    Ok(iv)
}

struct Cipher {
    key: aead::LessSafeKey,
    aad: aead::Aad<Vec<u8>>,
}

impl Cipher {
    fn seal(self, data: &[u8], iv: [u8; aead::NONCE_LEN]) -> Result<Vec<u8>> {
        let mut bytes = vec![0; HEADER + data.len()];
        let (header, body) = bytes.split_at_mut(HEADER);
        body.copy_from_slice(data);
        let nonce = aead::Nonce::assume_unique_for_key(iv);
        let tag = self
            .key
            .seal_in_place_separate_tag(nonce, self.aad, body)
            .map_err(|_| BAD_BOX)?;
        header[..iv.len()].copy_from_slice(&iv);
        header[iv.len()..].copy_from_slice(tag.as_ref());
        Ok(bytes)
    }

    fn open_box(self, encoded: &str) -> Result<Zeroizing<Vec<u8>>> {
        if encoded.len() > ((MAX_TEXT + HEADER) * 4).div_ceil(3) {
            return Err(BAD_BOX.into());
        }
        let mut bytes = Zeroizing::new(B64.decode(encoded).map_err(|_| BAD_BOX)?);
        if bytes.len() > HEADER + MAX_TEXT {
            return Err(BAD_BOX.into());
        }
        self.open(&mut bytes)?;
        Ok(bytes)
    }

    fn open(self, bytes: &mut [u8]) -> Result<&[u8]> {
        if bytes.len() <= HEADER {
            return Err(BAD_BOX.into());
        }
        let (header, body) = bytes.split_at_mut(HEADER);
        let (iv, tag) = header.split_at(aead::NONCE_LEN);
        let nonce = aead::Nonce::try_assume_unique_for_key(iv).map_err(|_| BAD_BOX)?;
        let tag = aead::Tag::try_from(tag).map_err(|_| BAD_BOX)?;
        self.key
            .open_in_place_separate_tag(nonce, self.aad, tag, body, 0..)
            .map(|data| &*data)
            .map_err(|_| BAD_BOX.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Fixed synthetic vectors from Node's crypto implementation of the v2
    // binding, X25519 PKCS#8 inputs 0..32 and 32..64, grant bytes 64..96.
    const A: &str = "j0DFrbaPJWJK5bIU6nZ6bslNgp09e14a0bpvPiE4KF8";
    const B: &str = "NYBy1jZYgNGu6jKa35EhODhR7SGijjt16WXQ0s0WYlQ";
    fn bytes<const N: usize>(start: u8) -> [u8; N] {
        std::array::from_fn(|i| start + i as u8)
    }

    fn url() -> String {
        format!(
            "https://pair.example/join/{A}#1700000600000.{}",
            B64.encode(bytes::<32>(64))
        )
    }

    fn fixed(side: &str) -> Channel {
        let secret = B64.encode(bytes::<32>(if side == "starter" { 0 } else { 32 }));
        Channel::new(&url(), side, &secret, A, B, "Guest").unwrap()
    }

    #[test]
    fn node_proofs_and_boxes_match_both_directions() {
        let a = fixed("starter");
        let b = fixed("guest");
        for (sender, receiver, index, iv, message, proof, expected) in [
            (
                &a,
                &b,
                0,
                bytes(96),
                "Four minutes?",
                "qhPq8xy3zKfu5c_u0O0TYRTuIfk1cPRirctgfUARXZM",
                "YGFiY2RlZmdoaWpr7_FIOFxOg15UYhFPCl24PFQw31i41-i3C7HYN6g",
            ),
            (
                &b,
                &a,
                1,
                bytes(108),
                "240 · 例",
                "vmifu8_mEIGvJNuBM2S3FiFfC9mphx1zDwsnL3ryXC8",
                "bG1ub3BxcnN0dXZ3oAxQMJvFnnKPru_fbHI1ZGWFD9c0epMHuAs",
            ),
        ] {
            assert_eq!(sender.proof().unwrap(), proof);
            receiver.verify(sender.side, proof).unwrap();
            assert_eq!(sender.encrypt(index, message, iv).unwrap(), expected);
            assert_eq!(
                receiver.open(sender.side, index, expected).unwrap(),
                message
            );
        }
    }

    #[test]
    fn file_blob_and_metadata_match_node_and_require_their_own_context() {
        // Same Node fixture as the text vectors, file ID bytes 128..160.
        let a = fixed("starter");
        let b = fixed("guest");
        let id = B64.encode(bytes::<32>(128));
        let data = [0, 255, 254, 12];
        let mut blob = B64
            .decode("YGFiY2RlZmdoaWprAYUGnLXk6BuYL7F_6CUw_V_Ywek")
            .unwrap();
        assert_eq!(b.open_file("starter", &id, &mut blob).unwrap(), data);
        let encoded = concat!(
            "YGFiY2RlZmdoaWprk1MdRGtAZxcrVl8O2opEKWl9w066gKO-N4L-I6PSZcvoYh_mbTb5wbaM",
            "9XBHguXLeeQuFCPTfmZqL6rlJq9RA83IVUctvaOiC1_OQWgrO3cK7fmY5J-t462frR1vwdFX",
            "5fVnLWATugCuGkc3GVTNgYgnEaeuPOBLDXdBcFQWq_lKncnvrFnsAUR8IKnFAZ9amfuW3ygm",
            "AQL3rTa7Qxq1o3FWUYuRQnMjcX73x0q5RygsjboUL92ohXReHuN1iiuQZcmfunfoviy-OQ"
        );
        let mut meta = b.open_file_meta("starter", 7, encoded).unwrap();
        assert_eq!(meta.id, id);
        assert_eq!(meta.size, data.len());
        assert!(meta.note.is_none());
        assert!(serde_json::to_value(&meta).unwrap().get("note").is_none());
        let blob = a.seal_file(&id, &data).unwrap();
        assert_eq!(blob.len(), data.len() + HEADER);
        assert_ne!(a.seal_file(&id, &data).unwrap(), blob);
        assert_eq!(
            b.open_file("starter", &id, &mut blob.clone()).unwrap(),
            data
        );
        assert!(b.open_file("guest", &id, &mut blob.clone()).is_err());
        assert!(
            b.open_file("starter", &file_id().unwrap(), &mut blob.clone())
                .is_err()
        );
        for i in [0, aead::NONCE_LEN, HEADER] {
            let mut bad = blob.clone();
            bad[i] ^= 1;
            assert!(b.open_file("starter", &id, &mut bad).is_err());
        }
        let file = a.seal_file_meta(7, &meta).unwrap();
        let text = a.seal(7, &serde_json::to_string(&meta).unwrap()).unwrap();
        assert!(b.open("starter", 7, &file).is_err());
        assert!(b.open_file_meta("starter", 7, &text).is_err());
        assert!(b.open_file_meta("guest", 7, &file).is_err());
        assert!(b.open_file_meta("starter", 8, &file).is_err());
        meta.note = Some("x".repeat(MAX_TEXT));
        assert!(a.seal_file_meta(7, &meta).is_err());
    }

    #[test]
    fn bad_keys_cannot_create_a_channel() {
        let sk = B64.encode(bytes::<32>(0));
        let create = |peer: &str| Channel::new(&url(), "starter", &sk, A, peer, "Guest");
        assert!(create(A).is_err());
        assert!(create(&format!("{B}=")).is_err());
        assert!(Channel::new(&url(), "guest", &sk, A, B, "Guest").is_err());
        assert!(Channel::new(&url(), "other", &sk, A, B, "Guest").is_err());
        assert!(Channel::new(&url(), "starter", &sk, A, B, "Guest\n").is_err());
        for x in [0, 1] {
            let mut point = [0u8; 32];
            point[0] = x;
            assert!(create(&B64.encode(point)).is_err());
        }
        let mut high = *decode(B).unwrap();
        high[31] |= 128;
        assert!(create(&B64.encode(high)).is_err());
        let mut alias = [0xff; 32];
        alias[31] = 127;
        alias[0] = 0xed + 9; // p + basepoint
        assert!(create(&B64.encode(alias)).is_err());
        let opaque = B64.encode([0xff; 32]);
        assert!(key(&opaque));
        assert!(!key(&format!("{}_", &opaque[..42]))); // trailing bits
        assert!(!key(&format!("{opaque}=")));
    }

    #[test]
    fn proofs_and_boxes_require_the_original_context() {
        let b = fixed("guest");
        let proof = b.proof().unwrap();
        let message = b.seal(1, "one").unwrap();
        let sk = B64.encode(bytes::<32>(0));
        let (_, other) = generate().unwrap();
        for (url, name, peer) in [
            (url().replace("1700", "1701"), "Guest", B),
            (url().replace("pair.example", "other.example"), "Guest", B),
            (url(), "Another", B),
            (url(), "Guest", other.as_str()),
        ] {
            let wrong = Channel::new(&url, "starter", &sk, A, peer, name).unwrap();
            assert!(wrong.verify("guest", &proof).is_err());
            assert!(wrong.open("guest", 1, &message).is_err());
        }
        let a = fixed("starter");
        assert!(a.verify("starter", &proof).is_err());
        assert!(a.verify("other", &proof).is_err());
        assert!(a.verify("guest", &format!("{proof}=")).is_err());
        assert!(a.open("starter", 1, &message).is_err());
        assert!(a.open("guest", 0, &message).is_err());
        assert!(a.open("guest", 1, &format!("{message}=")).is_err());
        for i in [0, aead::NONCE_LEN, HEADER] {
            let mut corrupted = B64.decode(&message).unwrap();
            corrupted[i] ^= 1;
            assert!(a.open("guest", 1, &B64.encode(corrupted)).is_err());
        }
    }

    #[test]
    fn a_receipt_covers_one_side_and_these_exact_messages() {
        let (a, b) = (fixed("starter"), fixed("guest"));
        let seen = ["one".to_owned(), "two".to_owned()];
        let receipt = b.receipt(&seen).unwrap();
        a.verify_receipt("guest", &seen, &receipt).unwrap();
        assert_ne!(receipt, a.receipt(&seen).unwrap());
        assert_ne!(receipt, b.proof().unwrap());
        assert!(a.verify_receipt("starter", &seen, &receipt).is_err());
        assert!(a.verify_receipt("guest", &seen[..1], &receipt).is_err());
        assert!(a.verify_receipt("guest", &["one".into(), "other".into()], &receipt).is_err());
        assert!(a.verify_receipt("guest", &seen, &format!("{receipt}=")).is_err());
        let sk = B64.encode(bytes::<32>(0));
        let other = Channel::new(&url().replace("1700", "1701"), "starter", &sk, A, B, "Guest");
        assert!(other.unwrap().verify_receipt("guest", &seen, &receipt).is_err());
    }

    #[test]
    fn fresh_keys_and_message_bounds() {
        let (a, id) = generate().unwrap();
        let (b, peer) = generate().unwrap();
        let url = url().replace(A, &id);
        let starter = Channel::new(&url, "starter", &a, &id, &peer, "Guest").unwrap();
        let guest = Channel::new(&url, "guest", &b, &id, &peer, "Guest").unwrap();
        guest.verify("starter", &starter.proof().unwrap()).unwrap();
        starter.verify("guest", &guest.proof().unwrap()).unwrap();
        let text = "é".repeat(2048);
        let encrypted = starter.seal(199, &text).unwrap();
        assert_eq!(guest.open("starter", 199, &encrypted).unwrap(), text);
        assert_ne!(starter.seal(199, &text).unwrap(), encrypted);
        assert!(starter.seal(200, &text).is_err());
        assert!(guest.open("starter", 200, &encrypted).is_err());
        assert!(starter.seal(1, &(text + "a")).is_err());
        assert!(starter.seal(1, " ").is_err());
        for bytes in [HEADER, HEADER + MAX_TEXT + 1] {
            assert!(
                guest
                    .open("starter", 199, &B64.encode(vec![0; bytes]))
                    .is_err()
            );
        }
    }
}
