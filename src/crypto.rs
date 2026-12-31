//! 酷狗协议所需的签名、AES-CBC、RSA 与 KRC 基础解码。
//!
//! 协议常量与算法思路参考 MIT 许可的 `KuGouMusicApi`（`util/crypto.js`、`util/helper.js`）
//! 与 `kugou_sdk`（`src/auth/crypto.rs`），此处为独立 Rust 实现。
//! 修复了参考 Python 脚本中的两个问题：
//! 1. RSA raw 填充使用**左侧补零**到模数字节长度（而非右侧补零）。
//! 2. AES-CBC 统一交给 `cbc` 库做一次 PKCS7 填充（不做双重填充）。

use crate::error::{Error, Result};
use crate::{t, tf};
use aes::{Aes128, Aes256};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use cbc::{Decryptor, Encryptor};
use cipher::{BlockDecryptMut, BlockEncryptMut, KeyIvInit, block_padding::Pkcs7};
use md5::{Digest, Md5};
use num_bigint::BigUint;
use rand::RngCore;
use rand::rngs::OsRng;
use rsa::pkcs8::DecodePublicKey;
use rsa::traits::PublicKeyParts;
use rsa::{Pkcs1v15Encrypt, RsaPublicKey};
use serde_json::Value;
use std::collections::BTreeMap;

pub type Params = BTreeMap<String, Value>;

pub fn md5_hex(data: impl AsRef<[u8]>) -> String {
    let digest = Md5::digest(data.as_ref());
    hex::encode(digest)
}

pub fn md5_parts(parts: &[&[u8]]) -> String {
    let mut hasher = Md5::new();
    for part in parts {
        hasher.update(part);
    }
    hex::encode(hasher.finalize())
}

/// JS 模板字符串语义的参数值字符串化。
/// bool -> `"true"/"false"`，数组/对象 -> 紧凑 JSON，null -> 空串。
pub fn value_to_param_string(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::Null => String::new(),
        Value::Array(_) | Value::Object(_) => serde_json::to_string(value).unwrap_or_default(),
    }
}

/// 排序后的 `k=v` 无分隔符拼接串。`BTreeMap` 的 key 排序与 ASCII 键名的 JS `sort()` 一致。
pub fn canonical_pairs(params: &Params) -> String {
    let mut out = String::new();
    for (k, v) in params {
        if k == "signature" {
            continue;
        }
        out.push_str(k);
        out.push('=');
        out.push_str(&value_to_param_string(v));
    }
    out
}

/// 使用与签名完全相同的 `value_to_param_string` 生成 URL query，避免签名串与线上串不一致。
/// 已计算出的 `signature` 也会包含在 query 中（计算签名时由 `canonical_pairs` 自动排除）。
pub fn encode_query(params: &Params) -> String {
    let mut serializer = url::form_urlencoded::Serializer::new(String::new());
    for (k, v) in params {
        serializer.append_pair(k, &value_to_param_string(v));
    }
    serializer.finish()
}

pub fn sign_android(params: &Params, body: &[u8], salt: &str) -> String {
    md5_parts(&[
        salt.as_bytes(),
        canonical_pairs(params).as_bytes(),
        body,
        salt.as_bytes(),
    ])
}

pub fn sign_web(params: &Params, body: &[u8]) -> String {
    md5_parts(&[
        crate::platform::WEB_SALT.as_bytes(),
        canonical_pairs(params).as_bytes(),
        body,
        crate::platform::WEB_SALT.as_bytes(),
    ])
}

/// `/v5/url` 等 tracker 接口的 `key`：MD5(lowercase_hash + key_salt + appid + mid + userid)。
pub fn sign_track_key(hash: &str, key_salt: &str, appid: u32, mid: &str, userid: u64) -> String {
    md5_parts(&[
        hash.trim().to_ascii_lowercase().as_bytes(),
        key_salt.as_bytes(),
        appid.to_string().as_bytes(),
        mid.as_bytes(),
        userid.to_string().as_bytes(),
    ])
}

/// 官方 `mid`：MD5(guid) 的 128 位整数十进制表示（等价于 hex 字符串转大整数）。
pub fn mid_from_guid(guid: &str) -> String {
    let hex_digest = md5_hex(guid.as_bytes());
    BigUint::parse_bytes(hex_digest.as_bytes(), 16)
        .map(|n| n.to_str_radix(10))
        .unwrap_or_else(|| "0".to_string())
}

pub fn random_alnum(len: usize, alphabet: &[u8]) -> String {
    let mut rng = OsRng;
    (0..len)
        .map(|_| {
            let idx = (rng.next_u32() as usize) % alphabet.len();
            alphabet[idx] as char
        })
        .collect()
}

pub fn aes_encrypt_pkcs7(key: &[u8], iv: &[u8], plain: &[u8]) -> Result<Vec<u8>> {
    match key.len() {
        16 => Ok(Encryptor::<Aes128>::new_from_slices(key, iv)
            .map_err(|e| Error::Crypto(tf!("domain.crypto.aes128_init_failed", "error" => e)))?
            .encrypt_padded_vec_mut::<Pkcs7>(plain)),
        32 => Ok(Encryptor::<Aes256>::new_from_slices(key, iv)
            .map_err(|e| Error::Crypto(tf!("domain.crypto.aes256_init_failed", "error" => e)))?
            .encrypt_padded_vec_mut::<Pkcs7>(plain)),
        n => Err(Error::Crypto(
            tf!("domain.crypto.aes_key_length_unsupported", "length" => n),
        )),
    }
}

pub fn aes_decrypt_pkcs7(key: &[u8], iv: &[u8], ciphertext: &[u8]) -> Result<Vec<u8>> {
    if ciphertext.is_empty() || !ciphertext.len().is_multiple_of(16) {
        return Err(Error::Crypto(t!("domain.crypto.aes_cbc_block_length")));
    }
    match key.len() {
        16 => Decryptor::<Aes128>::new_from_slices(key, iv)
            .map_err(|e| Error::Crypto(tf!("domain.crypto.aes128_init_failed", "error" => e)))?
            .decrypt_padded_vec_mut::<Pkcs7>(ciphertext)
            .map_err(|_| Error::Crypto(t!("domain.crypto.aes128_decrypt_failed"))),
        32 => Decryptor::<Aes256>::new_from_slices(key, iv)
            .map_err(|e| Error::Crypto(tf!("domain.crypto.aes256_init_failed", "error" => e)))?
            .decrypt_padded_vec_mut::<Pkcs7>(ciphertext)
            .map_err(|_| Error::Crypto(t!("domain.crypto.aes256_decrypt_failed"))),
        n => Err(Error::Crypto(
            tf!("domain.crypto.aes_key_length_unsupported", "length" => n),
        )),
    }
}

fn load_public_key(pem: &str) -> Result<RsaPublicKey> {
    // 上游内置公钥是单行 216 字符 Base64（未按 64 列折行），部分严格 PEM 解析器会拒绝。
    // 这里显式提取 SPKI Base64 后按 DER 解析，兼容单行 PEM、多行 PEM 与裸 Base64。
    let b64: String = pem
        .lines()
        .map(str::trim)
        .filter(|line| !line.starts_with("-----"))
        .flat_map(str::chars)
        .filter(|c| !c.is_whitespace())
        .collect();
    let der = B64
        .decode(b64.as_bytes())
        .map_err(|e| Error::Crypto(tf!("domain.crypto.rsa_pubkey_base64_failed", "error" => e)))?;
    RsaPublicKey::from_public_key_der(&der)
        .map_err(|e| Error::Crypto(tf!("domain.crypto.rsa_pubkey_parse_failed", "error" => e)))
}

/// RSAES-PKCS1-v1_5 加密，返回定长小写 hex（256 字符）。
pub fn rsa_pkcs1_hex(pem: &str, msg: &[u8]) -> Result<String> {
    let key = load_public_key(pem)?;
    let mut rng = OsRng;
    let out = key
        .encrypt(&mut rng, Pkcs1v15Encrypt, msg)
        .map_err(|e| Error::Crypto(tf!("domain.crypto.rsa_pkcs1_encrypt_failed", "error" => e)))?;
    Ok(hex::encode(out))
}

/// RSA/ECB/NoPadding（无填充）：左侧补零到模数字节长度，返回定长大写 hex。
pub fn rsa_raw_hex(pem: &str, msg: &[u8]) -> Result<String> {
    let key = load_public_key(pem)?;
    let k = key.size();
    if msg.len() > k {
        return Err(Error::Crypto(tf!(
            "domain.crypto.rsa_raw_too_long",
            "actual" => msg.len(),
            "limit" => k
        )));
    }
    let mut em = vec![0u8; k];
    em[k - msg.len()..].copy_from_slice(msg);
    let m = rsa::BigUint::from_bytes_be(&em);
    let c = m.modpow(key.e(), key.n());
    let raw = c.to_bytes_be();
    let mut out = vec![0u8; k];
    out[k - raw.len().min(k)..].copy_from_slice(&raw[raw.len().saturating_sub(k)..]);
    Ok(hex::encode_upper(out))
}

/// 设备注册用 `playlistAesEncrypt`：6 位随机 key，MD5 前 16 位作 AES-128 key、后 16 位作 IV，
/// 返回 `(6位key, base64密文)`。
pub fn playlist_aes_encrypt(plain: &[u8]) -> (String, String) {
    let key = random_alnum(6, b"abcdefghijklmnopqrstuvwxyz0123456789");
    let digest = md5_hex(key.as_bytes());
    let aes_key = &digest.as_bytes()[..16];
    let iv = &digest.as_bytes()[16..32];
    let encrypted = aes_encrypt_pkcs7(aes_key, iv, plain).expect("16-byte AES key is valid");
    (key, B64.encode(encrypted))
}

/// 兼容设备注册响应的三种编码：原始二进制 AES 密文、base64 文本密文、明文 JSON。
pub fn decrypt_register_response(raw: &[u8], short_key: &str) -> Result<Vec<u8>> {
    let is_json = |b: &[u8]| serde_json::from_slice::<Value>(b).is_ok();
    let text = std::str::from_utf8(raw).ok().map(str::trim);
    if let Some(t) = text.filter(|t| t.starts_with('{'))
        && is_json(t.as_bytes())
    {
        return Ok(t.as_bytes().to_vec());
    }
    let digest = md5_hex(short_key.as_bytes());
    let aes_key = &digest.as_bytes()[..16];
    let iv = &digest.as_bytes()[16..32];
    // 优先识别 base64 文本，避免 base64 文本长度恰为 16 倍数时被误当二进制密文试解。
    if let Some(t) = text
        && let Ok(decoded) = B64.decode(t.as_bytes())
        && decoded.len() % 16 == 0
        && let Ok(pt) = aes_decrypt_pkcs7(aes_key, iv, &decoded)
        && is_json(&pt)
    {
        return Ok(pt);
    }
    if raw.len().is_multiple_of(16)
        && let Ok(pt) = aes_decrypt_pkcs7(aes_key, iv, raw)
        && is_json(&pt)
    {
        return Ok(pt);
    }
    Err(Error::Crypto(t!("domain.crypto.register_decrypt_failed")))
}

/// 登录/续期临时会话 AES：tempKey 16 字符 -> MD5 hex（32 个 ASCII 字符）作 AES-256 key，
/// 后 16 个字符作 IV，密文为 hex。与 `KuGouMusicApi` `cryptoAesEncrypt` 一致。
pub struct SessionAes {
    pub temp_key: String,
    key: [u8; 32],
    iv: [u8; 16],
}

impl SessionAes {
    pub fn random() -> Self {
        let temp_key = random_alnum(16, b"abcdefghijklmnopqrstuvwxyz0123456789");
        Self::from_temp_key(&temp_key)
    }

    pub fn from_temp_key(temp_key: &str) -> Self {
        let hex_key = md5_hex(temp_key.as_bytes());
        let mut key = [0u8; 32];
        key.copy_from_slice(hex_key.as_bytes());
        let mut iv = [0u8; 16];
        iv.copy_from_slice(&hex_key.as_bytes()[16..32]);
        Self {
            temp_key: temp_key.to_string(),
            key,
            iv,
        }
    }

    pub fn encrypt_hex(&self, plain: &[u8]) -> Result<String> {
        let ct = aes_encrypt_pkcs7(&self.key, &self.iv, plain)?;
        Ok(hex::encode(ct))
    }

    pub fn decrypt_hex(&self, cipher_hex: &str) -> Result<Vec<u8>> {
        let ct = hex::decode(cipher_hex.trim()).map_err(|e| {
            Error::Crypto(tf!("domain.crypto.secu_params_hex_failed", "error" => e))
        })?;
        aes_decrypt_pkcs7(&self.key, &self.iv, &ct)
    }
}

/// `p3` 固定平台 AES-256（key/iv 为 ASCII 字符串），返回 hex。
pub fn fixed_aes256_encrypt_hex(plain: &[u8], key_ascii: &str, iv_ascii: &str) -> Result<String> {
    if key_ascii.len() != 32 || iv_ascii.len() != 16 {
        return Err(Error::Crypto(t!("domain.crypto.fixed_aes_len_invalid")));
    }
    let ct = aes_encrypt_pkcs7(key_ascii.as_bytes(), iv_ascii.as_bytes(), plain)?;
    Ok(hex::encode(ct))
}

pub const KRC_KEY: [u8; 16] = [
    64, 71, 97, 119, 94, 50, 116, 71, 81, 54, 49, 45, 206, 210, 110, 105,
];

/// 解码 `krc1` 格式：前 4 字节 magic，后接循环异或字节，再 zlib 解压。
pub fn decode_krc_payload(raw: &[u8]) -> Result<String> {
    use flate2::read::ZlibDecoder;
    use std::io::Read;

    if raw.len() < 5 || &raw[..4] != b"krc1" {
        return Err(Error::Crypto(t!("domain.crypto.krc_missing_header")));
    }
    let mut xored = Vec::with_capacity(raw.len() - 4);
    for (i, b) in raw[4..].iter().enumerate() {
        xored.push(b ^ KRC_KEY[i % KRC_KEY.len()]);
    }
    const MAX_LYRICS: usize = 2 * 1024 * 1024;
    let mut decoder = ZlibDecoder::new(&xored[..]).take((MAX_LYRICS + 1) as u64);
    let mut buf = Vec::new();
    decoder
        .read_to_end(&mut buf)
        .map_err(|e| Error::Crypto(tf!("domain.crypto.krc_zlib_failed", "error" => e)))?;
    if buf.len() > MAX_LYRICS {
        return Err(Error::Verification(t!("domain.crypto.krc_too_large")));
    }
    String::from_utf8(buf)
        .map_err(|e| Error::Crypto(tf!("domain.crypto.krc_invalid_utf8", "error" => e)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::Compression;
    use flate2::write::ZlibEncoder;
    use std::io::Write;

    #[test]
    fn android_signature_matches_python_reference() {
        // 与基线 Python 脚本 js_val/sign_android 对拍
        let mut p = Params::new();
        p.insert("b".into(), serde_json::json!(true));
        p.insert("a".into(), serde_json::json!(123));
        p.insert("c".into(), serde_json::json!("晴天"));
        assert_eq!(canonical_pairs(&p), "a=123b=truec=晴天");
        let sig = sign_android(&p, b"", "OIlwieks28dk2k092lksi2UIkp");
        assert_eq!(sig.len(), 32);
        assert_eq!(sig, "45f0df430578c60eb58ea032497f77bf");
        // query 编码必须包含相同的字符串化值
        let q = encode_query(&p);
        assert!(q.contains("b=true"));
        assert!(q.contains("a=123"));
    }

    #[test]
    fn mid_is_decimal_md5() {
        assert_eq!(mid_from_guid(""), "281949768489412648962353822266799178366");
        assert_eq!(md5_hex(b""), "d41d8cd98f00b204e9800998ecf8427e");
    }

    #[test]
    fn aes_roundtrip_and_pkcs7_single_padding() {
        let plain = "{\"hello\":\"世界\"}".as_bytes();
        let key = b"0123456789abcdef";
        let iv = b"fedcba9876543210";
        let ct = aes_encrypt_pkcs7(key, iv, plain).unwrap();
        assert_eq!(ct.len() % 16, 0);
        assert_eq!(aes_decrypt_pkcs7(key, iv, &ct).unwrap(), plain);
    }

    #[test]
    fn playlist_aes_and_response_decrypt_work_with_raw_and_base64() {
        let body = b"{\"status\":1,\"data\":{\"dfid\":\"test-dfid\"}}";
        let (k, body_b64) = playlist_aes_encrypt(b"{\"device\":1}");
        assert_eq!(k.len(), 6);
        assert!(!body_b64.is_empty());
        let digest = md5_hex(k.as_bytes());
        let enc =
            aes_encrypt_pkcs7(&digest.as_bytes()[..16], &digest.as_bytes()[16..32], body).unwrap();
        assert_eq!(decrypt_register_response(&enc, &k).unwrap(), body);
        assert_eq!(
            decrypt_register_response(B64.encode(&enc).as_bytes(), &k).unwrap(),
            body
        );
        assert_eq!(decrypt_register_response(body, &k).unwrap(), body);
        assert!(decrypt_register_response(b"bad ciphertext length", &k).is_err());
    }

    #[test]
    fn session_aes_uses_md5_hex_ascii_and_hex_ciphertext() {
        let s = SessionAes::from_temp_key("0123456789abcdef");
        assert_eq!(s.key.as_slice(), b"4032af8d61035123906e58e067140cc5");
        assert_eq!(&s.iv, b"906e58e067140cc5");
        let msg = b"{\"token\":\"abc\"}";
        let hex_ct = s.encrypt_hex(msg).unwrap();
        assert!(hex_ct.chars().all(|c| c.is_ascii_hexdigit()));
        assert_eq!(s.decrypt_hex(&hex_ct).unwrap(), msg);
    }

    #[test]
    fn rsa_ciphertext_encoding_has_expected_length_and_case() {
        let raw = rsa_raw_hex(crate::platform::STANDARD_RSA_PEM, b"{\"a\":1}").unwrap();
        assert_eq!(raw.len(), 256);
        assert!(
            raw.chars()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_lowercase())
        );
        let pk = rsa_pkcs1_hex(crate::platform::STANDARD_RSA_PEM, b"{\"a\":1}").unwrap();
        assert_eq!(pk.len(), 256);
    }

    #[test]
    fn krc_decode_roundtrip() {
        let text = "[1000,2000]<0,500,0>晴<500,500,0>天";
        let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
        enc.write_all(text.as_bytes()).unwrap();
        let compressed = enc.finish().unwrap();
        let mut raw = b"krc1".to_vec();
        for (i, b) in compressed.iter().enumerate() {
            raw.push(b ^ KRC_KEY[i % KRC_KEY.len()]);
        }
        assert_eq!(decode_krc_payload(&raw).unwrap(), text);
    }

    #[test]
    fn fixed_p3_aes_length_is_32_bytes_ascii() {
        let ct = fixed_aes256_encrypt_hex(
            b"{\"clienttime\":1,\"token\":\"t\"}",
            "90b8382a1bb4ccdcf063102053fd75b8",
            "f063102053fd75b8",
        )
        .unwrap();
        assert_eq!(ct.len() % 32, 0);
    }

    #[test]
    fn krc_oversize_cut_mid_char_reports_limit_and_bad_utf8_reports_crypto() {
        let wrap = |plain: &[u8]| {
            let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
            enc.write_all(plain).unwrap();
            let compressed = enc.finish().unwrap();
            let mut raw = b"krc1".to_vec();
            for (i, b) in compressed.iter().enumerate() {
                raw.push(b ^ KRC_KEY[i % KRC_KEY.len()]);
            }
            raw
        };
        // "é" 为 2 字节 UTF-8，2 MiB + 1 为奇数字节，截断必落在字符中间
        let over = decode_krc_payload(&wrap("é".repeat(1_100_000).as_bytes())).unwrap_err();
        assert!(
            matches!(over, Error::Verification(_)),
            "超长 KRC 应报容量超限而非 UTF-8 解码失败：{over}"
        );
        let bad_utf8 = decode_krc_payload(&wrap(&[0xff, 0xfe])).unwrap_err();
        assert!(
            matches!(bad_utf8, Error::Crypto(_)),
            "未超长但非法 UTF-8 应报解码错误：{bad_utf8}"
        );
    }
}
