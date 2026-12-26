//! LUKS1 and LUKS2: inspect exposes UUID/version and public slot identifiers.
//! unlock authenticates one selected password slot and returns a read-only
//! crypt::Volume. Single crypt segment, PBKDF2/SHA1,256,512 or Argon2i/id,
//! LUKS AF, AES-XTS plain64 and CBC-ESSIV/SHA256. No reencryption/integrity.
use crate::{
    crypt::{Layout, Mode, Secret, Volume},
    discover::{
        probe::{be16, be32, big, bytes},
        Reader,
    },
};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::Value;
use sha1::Sha1;
use sha2::{Digest, Sha256, Sha512};
use std::{
    io,
    time::{Duration, Instant},
};
use subtle::ConstantTimeEq;
use zeroize::{Zeroize, Zeroizing};
fn bad() -> io::Error {
    io::Error::other("LUKS 卷头、密钥槽参数无效或暂不支持")
}
fn text(b: &[u8]) -> io::Result<&str> {
    std::str::from_utf8(b.split(|x| *x == 0).next().unwrap_or_default()).map_err(|_| bad())
}
pub fn detect(b: &[u8]) -> Option<u16> {
    if b.len() < 512 || &b[..6] != b"LUKS\xba\xbe" {
        return None;
    }
    match be16(b, 6) {
        1 if be32(b, 104) >= 2 && matches!(be32(b, 108), 16 | 32 | 64) => Some(1),
        2 if big(b, 8).is_power_of_two() && (16384..=4194304).contains(&big(b, 8)) => Some(2),
        _ => None,
    }
}
fn digest(name: &str, data: &[u8]) -> io::Result<Secret> {
    macro_rules! hash {
        ($h:ty) => {{
            let mut x = <$h>::digest(data);
            let v = Zeroizing::new(x.to_vec());
            x.as_mut_slice().zeroize();
            v
        }};
    }
    Ok(match name {
        "sha1" => hash!(Sha1),
        "sha256" => hash!(Sha256),
        "sha512" => hash!(Sha512),
        _ => return Err(bad()),
    })
}
// The selected keyslot and volume-key digest share one PBKDF2 budget.
// Only the two PBKDF2 calls and their calibration are charged, never disk I/O.
const SAMPLE_ROUNDS: u32 = 8192;
const MAX_ROUNDS: u32 = 20_000_000;
pub const PBKDF2_TIME_ERROR: &str =
    "LUKS PBKDF2 预计超出本机单次解锁的 6 秒计算预算。可在系统负载较低时重试。";
pub const PBKDF2_LIMIT_ERROR: &str = "LUKS PBKDF2 迭代次数超过单次派生 2000 万次的上限。";

struct Pbkdf2Budget {
    remaining: Duration,
}

impl Pbkdf2Budget {
    fn new() -> Self {
        Self {
            remaining: Duration::from_secs(6),
        }
    }

    fn charge(&mut self, elapsed: Duration) {
        self.remaining = self.remaining.saturating_sub(elapsed);
    }

    fn fits(&self, sample: Duration, rounds: u32) -> bool {
        !sample.is_zero()
            && sample.as_nanos() * u128::from(rounds)
                <= self.remaining.as_nanos() * u128::from(SAMPLE_ROUNDS)
    }

    fn derive(
        &mut self,
        hash: &str,
        pwd: &[u8],
        salt: &[u8],
        iters: u32,
        n: usize,
    ) -> io::Result<Secret> {
        if iters == 0 || !(8..=128).contains(&salt.len()) || !(1..=64).contains(&n) {
            return Err(bad());
        }
        if iters > MAX_ROUNDS {
            return Err(io::Error::other(PBKDF2_LIMIT_ERROR));
        }
        if self.remaining.is_zero() {
            return Err(io::Error::other(PBKDF2_TIME_ERROR));
        }
        if iters > SAMPLE_ROUNDS {
            // Match hash and output length with public inputs. The library runs
            // each derivation to completion, so this is a preflight estimate.
            let start = Instant::now();
            derive_exact(hash, b"jiyi calibration", &[0; 32], SAMPLE_ROUNDS, n)?;
            let sample = start.elapsed();
            self.charge(sample);
            if !self.fits(sample, iters) {
                return Err(io::Error::other(PBKDF2_TIME_ERROR));
            }
        }
        let start = Instant::now();
        let result = derive_exact(hash, pwd, salt, iters, n);
        self.charge(start.elapsed());
        result
    }
}

fn derive_exact(hash: &str, pwd: &[u8], salt: &[u8], iters: u32, n: usize) -> io::Result<Secret> {
    let mut out = Zeroizing::new(vec![0; n]);
    use pbkdf2::pbkdf2_hmac;
    match hash {
        "sha1" => pbkdf2_hmac::<Sha1>(pwd, salt, iters, &mut out),
        "sha256" => pbkdf2_hmac::<Sha256>(pwd, salt, iters, &mut out),
        "sha512" => pbkdf2_hmac::<Sha512>(pwd, salt, iters, &mut out),
        _ => return Err(bad()),
    }
    Ok(out)
}
fn kdf(budget: &mut Pbkdf2Budget, k: &Value, pwd: &[u8], size: usize) -> io::Result<Secret> {
    let salt = decode(&k["salt"])?;
    match string(k, "type")? {
        "pbkdf2" => budget.derive(string(k, "hash")?, pwd, &salt, num(k, "iterations")?, size),
        kind @ ("argon2i" | "argon2id") => {
            use argon2::{Algorithm, Argon2, Block, Params, Version};
            let mem = num(k, "memory")?;
            let t = num(k, "time")?;
            let lanes = num(k, "cpus")?;
            if !(8..=1048576).contains(&mem)
                || !(1..=32).contains(&t)
                || !(1..=64).contains(&lanes)
                || mem as u64 * 2048 > crate::memory::available().unwrap_or(256 << 20)
            {
                return Err(io::Error::other("Argon2 参数超过安全预算或可用内存不足"));
            }
            let params = Params::new(mem, t, lanes, Some(size)).map_err(|_| bad())?;
            let count = params.block_count();
            let hasher = Argon2::new(
                if kind == "argon2id" {
                    Algorithm::Argon2id
                } else {
                    Algorithm::Argon2i
                },
                Version::V0x13,
                params,
            );
            let mut work = Zeroizing::new(Vec::new());
            work.try_reserve_exact(count).map_err(|_| bad())?;
            work.resize(count, Block::default());
            let mut out = Zeroizing::new(vec![0; size]);
            hasher
                .hash_password_into_with_memory(pwd, &salt, &mut out, &mut work[..])
                .map_err(|_| bad())?;
            Ok(out)
        }
        _ => Err(bad()),
    }
}
fn merge(raw: &[u8], hash: &str, stripes: usize, n: usize) -> io::Result<Secret> {
    let step = digest(hash, &[])?.len();
    let mut result = Zeroizing::new(vec![0; n]);
    let mut input = Zeroizing::new([0u8; 68]);
    for (index, part) in raw.chunks_exact(n).take(stripes).enumerate() {
        for (x, y) in result.iter_mut().zip(part) {
            *x ^= *y
        }
        if index + 1 == stripes {
            break;
        }
        for (i, chunk) in result.chunks_mut(step).enumerate() {
            input[..4].copy_from_slice(&(i as u32).to_be_bytes());
            input[4..4 + chunk.len()].copy_from_slice(chunk);
            let value = digest(hash, &input[..4 + chunk.len()])?;
            chunk.copy_from_slice(&value[..chunk.len()])
        }
    }
    Ok(result)
}
fn string<'a>(v: &'a Value, k: &str) -> io::Result<&'a str> {
    v[k].as_str().ok_or_else(bad)
}
fn num(v: &Value, k: &str) -> io::Result<u32> {
    v[k].as_u64()
        .and_then(|n| n.try_into().ok())
        .ok_or_else(bad)
}
fn decimal(v: &Value, k: &str) -> io::Result<u64> {
    string(v, k)?.parse().map_err(|_| bad())
}
fn decode(v: &Value) -> io::Result<Vec<u8>> {
    STANDARD
        .decode(v.as_str().filter(|s| s.len() <= 192).ok_or_else(bad)?)
        .map_err(|_| bad())
}
#[derive(serde::Serialize)]
pub struct Info {
    pub version: u16,
    pub uuid: String,
    pub slots: Vec<u32>,
    pub sector_size: u32,
    pub cipher: String,
    pub offset: u64,
}
struct Header {
    info: Info,
    bin: Vec<u8>,
    meta: Value,
}
fn header(r: &dyn Reader, base: u64, len: u64) -> io::Result<Header> {
    if len < 4096 || base.checked_add(len).is_none() {
        return Err(bad());
    }
    let mut bin = bytes(r, base, 4096)?;
    let version = detect(&bin).ok_or_else(bad)?;
    if version == 1 {
        let slots = (0..8)
            .filter(|i| be32(&bin, 208 + 48 * (*i as usize)) == 0x00ac71f3)
            .collect();
        let info = Info {
            version,
            uuid: text(&bin[168..208])?.into(),
            slots,
            sector_size: 512,
            cipher: format!("{}-{}", text(&bin[8..40])?, text(&bin[40..72])?),
            offset: be32(&bin, 104) as u64 * 512,
        };
        return Ok(Header {
            info,
            bin,
            meta: Value::Null,
        });
    }
    let n = big(&bin, 8);
    if 2 * n > len {
        return Err(bad());
    }
    let mut valid = None;
    for offset in [0, n] {
        let Ok(mut block) = bytes(r, base + offset, n as usize) else {
            continue;
        };
        if &block[..6]
            != if offset == 0 {
                b"LUKS\xba\xbe"
            } else {
                b"SKUL\xba\xbe"
            }
            || be16(&block, 6) != 2
            || big(&block, 8) != n
            || big(&block, 256) != offset
        {
            continue;
        }
        let mut check = [0; 64];
        check.copy_from_slice(&block[448..512]);
        block[448..512].fill(0);
        let Ok(hash) = digest(text(&block[72..104])?, &block) else {
            continue;
        };
        if hash[..] == check[..hash.len()]
            && valid
                .as_ref()
                .is_none_or(|old: &Vec<u8>| big(old, 16) < big(&block, 16))
        {
            valid = Some(block)
        }
    }
    bin = valid.ok_or_else(|| io::Error::other("LUKS2 卷头校验失败"))?;
    let s = text(&bin[4096..])?;
    if s.len() > 512 * 1024 {
        return Err(bad());
    }
    let meta: Value = serde_json::from_str(s).map_err(|_| bad())?;
    let seg = &meta["segments"]["0"];
    if meta["segments"].as_object().is_none_or(|m| m.len() != 1)
        || seg["type"] != "crypt"
        || !seg["integrity"].is_null()
        || seg["flags"].as_array().is_some_and(|v| !v.is_empty())
        || !meta["config"]["requirements"].is_null()
    {
        return Err(bad());
    }
    let slots = meta["keyslots"]
        .as_object()
        .ok_or_else(bad)?
        .keys()
        .filter_map(|s| s.parse::<u32>().ok().filter(|&n| n < 32))
        .collect();
    let info = Info {
        version,
        uuid: text(&bin[168..208])?.into(),
        slots,
        sector_size: num(seg, "sector_size")?,
        cipher: string(seg, "encryption")?.into(),
        offset: decimal(seg, "offset")?,
    };
    Ok(Header { info, bin, meta })
}
pub fn inspect(r: &dyn Reader, base: u64, len: u64) -> io::Result<Info> {
    Ok(header(r, base, len)?.info)
}
pub fn unlock(
    r: &dyn Reader,
    base: u64,
    len: u64,
    slot: u32,
    password: &[u8],
) -> io::Result<Volume> {
    let Header { info, bin, meta } = header(r, base, len)?;
    if !info.slots.contains(&slot) || info.offset >= len || password.len() > 4096 {
        return Err(bad());
    }
    let mode = Mode::luks(&info.cipher).ok_or_else(bad)?;
    let mut size = len - info.offset;
    let mut iv = 0;
    let mut bound = info.offset;
    let mut budget = Pbkdf2Budget::new();
    let (start, n, stripes, af, area_mode, derived, hash, salt, rounds, expected) =
        if info.version == 1 {
            let s = &bin[208 + slot as usize * 48..];
            let n = be32(&bin, 108);
            let hash = text(&bin[72..104])?;
            (
                be32(s, 40) as u64 * 512,
                n,
                be32(s, 44),
                hash,
                mode,
                budget.derive(hash, password, &s[8..40], be32(s, 4) as u32, n)?,
                hash,
                bin[132..164].to_vec(),
                be32(&bin, 164) as u32,
                bin[112..132].to_vec(),
            )
        } else {
            let seg = &meta["segments"]["0"];
            if seg["size"] != "dynamic" {
                size = decimal(seg, "size")?
            }
            iv = decimal(seg, "iv_tweak")?;
            let id = slot.to_string();
            let k = &meta["keyslots"][&id];
            let a = &k["area"];
            let n = num(k, "key_size")? as usize;
            let m = num(a, "key_size")? as usize;
            if !matches!(n, 16 | 32 | 64)
                || !matches!(m, 16 | 32 | 64)
                || k["type"] != "luks2"
                || a["type"] != "raw"
                || k["af"]["type"] != "luks1"
            {
                return Err(bad());
            }
            let start = decimal(a, "offset")?;
            let end = start.checked_add(decimal(a, "size")?).ok_or_else(bad)?;
            if start < 2 * big(&bin, 8) || end > bound {
                return Err(bad());
            }
            bound = end;
            let d = meta["digests"]
                .as_object()
                .and_then(|m| {
                    m.values().find(|v| {
                        v["type"] == "pbkdf2"
                            && v["keyslots"]
                                .as_array()
                                .is_some_and(|x| x.iter().any(|s| s == &id))
                            && v["segments"]
                                .as_array()
                                .is_some_and(|x| x.iter().any(|s| s == "0"))
                    })
                })
                .ok_or_else(bad)?;
            (
                start,
                n,
                num(&k["af"], "stripes")? as usize,
                string(&k["af"], "hash")?,
                Mode::luks(string(a, "encryption")?).ok_or_else(bad)?,
                kdf(&mut budget, &k["kdf"], password, m)?,
                string(d, "hash")?,
                decode(&d["salt"])?,
                num(d, "iterations")?,
                decode(&d["digest"])?,
            )
        };
    if !(1..=65536).contains(&stripes)
        || start < 1024
        || !(20..=64).contains(&expected.len())
        || size > len - info.offset
    {
        return Err(bad());
    }
    let amount = (n * stripes).next_multiple_of(512);
    if amount as u64 > bound.saturating_sub(start) {
        return Err(bad());
    }
    let key_area = Volume::new(
        Layout {
            start: base + start,
            size: amount as u64,
            sector: 512,
            iv: 0,
            mode: area_mode,
            bitlocker: false,
            relocated: None,
        },
        derived,
        base + len,
    )?;
    let mut raw = Zeroizing::new(vec![0; amount]);
    key_area.read(r, &mut raw, 0)?;
    let key = merge(&raw, af, stripes, n)?;
    let check = budget.derive(hash, &key, &salt, rounds, expected.len())?;
    if !bool::from(check.ct_eq(&expected)) {
        return Err(io::Error::other("无法验证所选 LUKS 密钥槽"));
    }
    Volume::new(
        Layout {
            start: base + info.offset,
            size,
            sector: info.sector_size,
            iv,
            mode,
            bitlocker: false,
            relocated: None,
        },
        key,
        base + len,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use aes::{cipher::KeyInit, Aes128};
    use base64::engine::general_purpose::STANDARD;
    use xts_mode::Xts128;

    #[test]
    fn rejects_excessive_work_before_derivation() {
        let mut budget = Pbkdf2Budget::new();
        let err = budget
            .derive("sha256", b"test", &[0; 16], MAX_ROUNDS + 1, 32)
            .unwrap_err();
        assert_eq!(err.to_string(), PBKDF2_LIMIT_ERROR);
        assert!(budget.derive("sha256", b"test", &[0; 16], 0, 32).is_err());
    }

    #[test]
    fn pbkdf2_budget_adapts_to_speed_and_charges_both_stages() {
        let mut budget = Pbkdf2Budget::new();
        let fast = Duration::from_millis(4);
        assert!(budget.fits(fast, 5_000_000));
        assert!(!budget.fits(Duration::from_millis(20), 3_000_000));
        assert!(!budget.fits(Duration::ZERO, MAX_ROUNDS));
        budget.charge(Duration::from_secs(4));
        assert!(!budget.fits(fast, 5_000_000));
        budget.charge(Duration::from_secs(3));
        let err = budget
            .derive("sha256", b"test", &[0; 16], 10, 32)
            .unwrap_err();
        assert_eq!(err.to_string(), PBKDF2_TIME_ERROR);
    }

    #[test]
    fn calibration_preserves_volume_parameters() {
        let salt = [3; 32];
        let rounds = SAMPLE_ROUNDS + 1;
        let derived = Pbkdf2Budget::new()
            .derive("sha256", b"test", &salt, rounds, 32)
            .unwrap();
        assert_eq!(*derived, pbkdf2_sha256(b"test", &salt, rounds, 32));
    }

    struct Mem(Vec<u8>);
    impl Reader for Mem {
        fn read_exact_at(&self, buf: &mut [u8], pos: u64) -> io::Result<()> {
            let at = pos as usize;
            let end = at.checked_add(buf.len()).ok_or_else(bad)?;
            if end > self.0.len() {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            buf.copy_from_slice(&self.0[at..end]);
            Ok(())
        }
    }
    fn put(dst: &mut [u8], src: &[u8]) {
        dst.fill(0);
        dst[..src.len()].copy_from_slice(src);
    }
    fn xts_encrypt(key: &[u8], data: &mut [u8], iv: u64) {
        let (c1, c2) = (
            Aes128::new_from_slice(&key[..16]).unwrap(),
            Aes128::new_from_slice(&key[16..32]).unwrap(),
        );
        let x = Xts128::new(c1, c2);
        for (i, chunk) in data.chunks_exact_mut(512).enumerate() {
            x.encrypt_sector(chunk, (iv as u128 + i as u128).to_le_bytes());
        }
    }
    fn pbkdf2_sha256(password: &[u8], salt: &[u8], iterations: u32, n: usize) -> Vec<u8> {
        let mut out = vec![0u8; n];
        pbkdf2::pbkdf2_hmac::<Sha256>(password, salt, iterations, &mut out);
        out
    }

    fn luks1_image(password: &[u8], key: &[u8], data: &[u8]) -> Vec<u8> {
        let mut img = vec![0u8; 8192];
        let mut h = vec![0u8; 4096];
        h[..6].copy_from_slice(b"LUKS\xba\xbe");
        h[6..8].copy_from_slice(&1u16.to_be_bytes());
        put(&mut h[8..40], b"aes");
        put(&mut h[40..72], b"xts-plain64");
        put(&mut h[72..104], b"sha256");
        h[104..108].copy_from_slice(&8u32.to_be_bytes());
        h[108..112].copy_from_slice(&(key.len() as u32).to_be_bytes());
        let salt = [0x11u8; 32];
        let rounds = 10u32;
        let expected = pbkdf2_sha256(key, &salt, rounds, 20);
        h[112..132].copy_from_slice(&expected);
        h[132..164].copy_from_slice(&salt);
        h[164..168].copy_from_slice(&rounds.to_be_bytes());
        put(&mut h[168..208], b"00112233-4455-6677-8899-aabbccddeeff");
        // 密钥槽 0，起始扇区 2（1024 字节），AF 条带 1。
        let s = &mut h[208..256];
        s[0..4].copy_from_slice(&0x00ac71f3u32.to_be_bytes());
        s[4..8].copy_from_slice(&(rounds + 1).to_be_bytes());
        s[8..40].copy_from_slice(&[0x22u8; 32]);
        s[40..44].copy_from_slice(&2u32.to_be_bytes());
        s[44..48].copy_from_slice(&1u32.to_be_bytes());
        img[..4096].copy_from_slice(&h);
        let derived = pbkdf2_sha256(password, &[0x22u8; 32], rounds + 1, key.len());
        let mut area = vec![0u8; 512];
        area[..key.len()].copy_from_slice(key);
        xts_encrypt(&derived, &mut area, 0);
        img[1024..1536].copy_from_slice(&area);
        let mut payload = data.to_vec();
        payload.resize(4096, 0);
        xts_encrypt(key, &mut payload, 0);
        img[4096..8192].copy_from_slice(&payload);
        img
    }

    #[test]
    fn luks1_detects_reports_and_unlocks() {
        let key = [0x5au8; 32];
        let data = b"BEGIN:VCARD\r\nVERSION:3.0\r\nFN:Luks1\r\nEND:VCARD\r\n".to_vec();
        let img = luks1_image(b"correct horse", &key, &data);
        assert_eq!(detect(&img[..512]), Some(1));
        assert_eq!(detect(&[0u8; 512]), None);
        let disk = Mem(img.clone());
        let info = inspect(&disk, 0, img.len() as u64).unwrap();
        assert_eq!(info.version, 1);
        assert_eq!(info.uuid, "00112233-4455-6677-8899-aabbccddeeff");
        assert_eq!(info.slots, vec![0]);
        assert_eq!(info.sector_size, 512);
        assert_eq!(info.cipher, "aes-xts-plain64");
        assert_eq!(info.offset, 4096);

        let vol = unlock(&disk, 0, img.len() as u64, 0, b"correct horse").unwrap();
        assert_eq!(vol.layout.size, 4096);
        let mut out = vec![0u8; 4096];
        vol.read(&disk, &mut out, 0).unwrap();
        assert_eq!(&out[..data.len()], &data[..]);
        assert!(out[data.len()..].iter().all(|&b| b == 0));

        // 错误口令与不存在的槽位。
        let e = unlock(&disk, 0, img.len() as u64, 0, b"wrong")
            .err()
            .unwrap();
        assert!(e.to_string().contains("密钥槽"));
        assert!(unlock(&disk, 0, img.len() as u64, 1, b"correct horse").is_err());

        // 不支持的加密模式。
        let mut bad = img;
        put(&mut bad[40..72], b"cbc-plain");
        let disk = Mem(bad);
        assert!(inspect(&disk, 0, 8192).is_ok());
        assert!(unlock(&disk, 0, 8192, 0, b"correct horse").is_err());
    }

    fn luks2_meta(
        key: &[u8],
        kdf_iter: u32,
        digest_iter: u32,
        salt: &[u8],
        digest_salt: &[u8],
    ) -> Value {
        let mut meta = serde_json::json!({
            "keyslots": {
                "0": {
                    "type": "luks2",
                    "key_size": key.len(),
                    "kdf": {"type":"pbkdf2", "hash":"sha256", "iterations": kdf_iter, "salt": STANDARD.encode(salt)},
                    "af": {"type":"luks1", "hash":"sha256", "stripes":1},
                    "area": {"type":"raw", "encryption":"aes-xts-plain64", "key_size":key.len(), "offset":"32768", "size":"512"}
                }
            },
            "digests": {
                "0": {
                    "type":"pbkdf2", "keyslots":["0"], "segments":["0"], "hash":"sha256",
                    "iterations": digest_iter, "salt": STANDARD.encode(digest_salt),
                    "digest": STANDARD.encode(pbkdf2_sha256(key, digest_salt, digest_iter, 32))
                }
            },
            "segments": {
                "0": {"type":"crypt", "offset":"1048576", "size":"dynamic", "sector_size":512,
                       "encryption":"aes-xts-plain64", "iv_tweak":"0", "integrity":null, "flags":[]}
            },
            "config": {"requirements": null}
        });
        let _ = &mut meta;
        meta
    }
    fn luks2_header(
        n: usize,
        magic: &[u8; 6],
        hdr_offset: u64,
        meta: &Value,
        seqid: u64,
    ) -> Vec<u8> {
        let mut b = vec![0u8; n];
        b[..6].copy_from_slice(magic);
        b[6..8].copy_from_slice(&2u16.to_be_bytes());
        b[8..16].copy_from_slice(&(n as u64).to_be_bytes());
        b[16..24].copy_from_slice(&seqid.to_be_bytes());
        put(&mut b[72..104], b"sha256");
        let uuid = b"00112233-4455-6677-8899-aabbccddeeff";
        b[168..168 + uuid.len()].copy_from_slice(uuid);
        b[256..264].copy_from_slice(&hdr_offset.to_be_bytes());
        let json = serde_json::to_vec(meta).unwrap();
        b[4096..4096 + json.len()].copy_from_slice(&json);
        let mut hash = Sha256::digest(&b);
        b[448..480].copy_from_slice(&hash);
        let _ = &mut hash;
        b
    }
    fn luks2_image(password: &[u8], key: &[u8], data: &[u8]) -> Vec<u8> {
        let n = 16384usize;
        let mut img = vec![0u8; 2 << 20];
        let kdf_iter = 50;
        let digest_iter = 10;
        let salt = [0x33u8; 16];
        let digest_salt = [0x44u8; 16];
        let meta = luks2_meta(key, kdf_iter, digest_iter, &salt, &digest_salt);
        let primary = luks2_header(n, b"LUKS\xba\xbe", 0, &meta, 1);
        let backup = luks2_header(n, b"SKUL\xba\xbe", n as u64, &meta, 2);
        img[..n].copy_from_slice(&primary);
        img[n..2 * n].copy_from_slice(&backup);
        let derived = pbkdf2_sha256(password, &salt, kdf_iter, key.len());
        let mut area = vec![0u8; 512];
        area[..key.len()].copy_from_slice(key);
        xts_encrypt(&derived, &mut area, 0);
        img[32768..33280].copy_from_slice(&area);
        let mut payload = data.to_vec();
        payload.resize(1 << 20, 0);
        xts_encrypt(key, &mut payload, 0);
        img[1 << 20..].copy_from_slice(&payload);
        img
    }

    #[test]
    fn luks2_inspects_unlocks_and_falls_back_to_backup_header() {
        let key = [0x77u8; 32];
        let data = b"hello luks2 payload".to_vec();
        let img = luks2_image(b"pw-luks2", &key, &data);
        let disk = Mem(img.clone());
        let info = inspect(&disk, 0, img.len() as u64).unwrap();
        assert_eq!(info.version, 2);
        assert_eq!(info.slots, vec![0]);
        assert_eq!(info.sector_size, 512);
        assert_eq!(info.cipher, "aes-xts-plain64");
        assert_eq!(info.offset, 1 << 20);
        let vol = unlock(&disk, 0, img.len() as u64, 0, b"pw-luks2").unwrap();
        assert_eq!(vol.layout.size, 1 << 20);
        let mut out = vec![0u8; 4096];
        vol.read(&disk, &mut out, 0).unwrap();
        assert_eq!(&out[..data.len()], &data[..]);
        assert!(unlock(&disk, 0, img.len() as u64, 0, b"bad").is_err());
        assert!(unlock(&disk, 0, img.len() as u64, 1, b"pw-luks2").is_err());

        // 主头校验失败时使用更新的备份头。
        let mut dmg = img.clone();
        dmg[100] ^= 1;
        let disk = Mem(dmg);
        let vol = unlock(&disk, 0, img.len() as u64, 0, b"pw-luks2").unwrap();
        assert_eq!(vol.layout.start, 1 << 20);

        // 两个头都损坏。
        let mut both = img;
        both[100] ^= 1;
        both[16384 + 100] ^= 1;
        assert!(inspect(&Mem(both), 0, 2 << 20).is_err());
    }

    #[test]
    fn luks2_rejects_unsupported_requirements_and_layouts() {
        let key = [0x12u8; 32];
        let base = luks2_meta(&key, 20, 5, &[1; 16], &[2; 16]);
        let n = 16384usize;
        let build = |meta: Value| {
            let mut img = vec![0u8; 2 << 20];
            let h = luks2_header(n, b"LUKS\xba\xbe", 0, &meta, 3);
            img[..n].copy_from_slice(&h);
            img
        };
        assert!(inspect(&Mem(build(base.clone())), 0, 2 << 20).is_ok());
        for mutate in [
            |m: &mut Value| m["config"]["requirements"] = serde_json::json!(["online-reencrypt"]),
            |m: &mut Value| m["segments"]["1"] = m["segments"]["0"].clone(),
            |m: &mut Value| m["segments"]["0"]["type"] = "plain".into(),
            |m: &mut Value| m["segments"]["0"]["flags"] = serde_json::json!(["sector-size"]),
        ] {
            let mut m = base.clone();
            mutate(&mut m);
            assert!(inspect(&Mem(build(m)), 0, 2 << 20).is_err());
        }
        // 非法的头大小与缺失头写保护。
        let mut img = vec![0u8; 4096];
        img[..6].copy_from_slice(b"LUKS\xba\xbe");
        img[6..8].copy_from_slice(&2u16.to_be_bytes());
        img[8..16].copy_from_slice(&12345u64.to_be_bytes());
        assert_eq!(detect(&img), None);
        // LUKS1 头过短/密钥字节不合法。
        let mut small = vec![0u8; 4096];
        small[..6].copy_from_slice(b"LUKS\xba\xbe");
        small[6..8].copy_from_slice(&1u16.to_be_bytes());
        small[104..108].copy_from_slice(&2u32.to_be_bytes());
        small[108..112].copy_from_slice(&16u32.to_be_bytes());
        assert_eq!(detect(&small), Some(1));
        assert!(inspect(&Mem(small), 0, 2048).is_err());
        assert!(inspect(&Mem(vec![0u8; 4096]), 0, 4096).is_err());
    }
}
