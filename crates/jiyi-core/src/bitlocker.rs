//! Authenticated read-only access to fully encrypted BitLocker v2 NTFS.
//! inspect: sector_size, size, method, protectors (public datum indices and
//! types). unlock: one explicitly selected user password or 48-digit recovery
//! password, AES-CCM protected VMK and FVEK, AES-XTS or CBC without diffuser.
//! No TPM, external keys, auto-unlock, conversion in progress, Vista or To Go.
//! Credentials are exact stdin bytes, never part of a view or diagnostic.
use crate::{
    crypt::{Layout, Mode, Secret, Volume},
    discover::{probe::bytes, Reader},
    endian::*,
};
use ccm::{
    aead::{AeadInPlace, KeyInit},
    consts::{U12, U16},
    Ccm,
};
use sha2::{Digest, Sha256};
use std::io;
use zeroize::{Zeroize, Zeroizing};
fn bad() -> io::Error {
    io::Error::other("BitLocker v2 元数据或加密布局不受支持")
}
fn auth() -> io::Error {
    io::Error::other("无法验证 BitLocker 凭据或卷密钥")
}
#[derive(serde::Serialize)]
pub struct Info {
    pub sector_size: u32,
    pub size: u64,
    pub method: usize,
    pub protectors: Vec<(usize, &'static str)>,
}
pub fn detect(b: &[u8]) -> bool {
    b.len() >= 512
        && &b[3..11] == b"-FVE-FS-"
        && matches!(u16le(b, 11), 512 | 1024 | 2048 | 4096)
        && wide(b, 176) > 0
}
fn entries(mut b: &[u8]) -> io::Result<Vec<&[u8]>> {
    let mut out = vec![];
    while !b.is_empty() {
        let n = u16le(b, 0);
        if n < 8 || n > b.len() || out.len() >= 2048 {
            return Err(bad());
        }
        out.push(&b[..n]);
        b = &b[n..]
    }
    Ok(out)
}
struct Metadata {
    info: Info,
    block: Vec<u8>,
    relocated: (u64, u64),
}
fn dataset(b: &[u8]) -> io::Result<Vec<&[u8]>> {
    if b.len() < 112 || le(b, 72) != 48 || le(b, 64) < 48 {
        return Err(bad());
    }
    entries(b.get(112..64 + le(b, 64)).ok_or_else(bad)?)
}
fn metadata(r: &dyn Reader, base: u64, len: u64) -> io::Result<Metadata> {
    if len < 4096 || base.checked_add(len).is_none() {
        return Err(bad());
    }
    let boot = bytes(r, base, 512)?;
    if !detect(&boot) {
        return Err(bad());
    }
    let sector = u16le(&boot, 11) as u64;
    let mut selected: Option<Metadata> = None;
    for offset in [176, 184, 192] {
        let pos = wide(&boot, offset) as u64;
        if pos < sector || !pos.is_multiple_of(sector) || len.saturating_sub(pos) < 112 {
            continue;
        }
        let Ok(head) = bytes(r, base + pos, 112) else {
            continue;
        };
        let n = u16le(&head, 8) * 16;
        if &head[..8] != b"-FVE-FS-"
            || u16le(&head, 10) != 2
            || !(112..=1_048_576).contains(&n)
            || (n + 8) as u64 > len - pos
            || head[32..56] != boot[176..200]
        {
            continue;
        }
        let Ok(block) = bytes(r, base + pos, n + 8) else {
            continue;
        };
        if le(&block, n + 4) as u32 != crc32fast::hash(&block[..n]) || le(&block, 64) > n - 64 {
            continue;
        }
        let size = wide(&block, 16) as u64;
        let relocated = (wide(&block, 56) as u64, le(&block, 28) as u64 * sector);
        if size > len
            || size < sector
            || !size.is_multiple_of(sector)
            || relocated.1 == 0
            || relocated.1 > 16 << 20
            || relocated.0 < relocated.1
            || relocated.1 > size.saturating_sub(relocated.0)
        {
            continue;
        }
        let mut protectors = vec![];
        for (index, e) in dataset(&block)?.iter().enumerate() {
            if u16le(e, 2) == 2 && u16le(e, 4) == 8 && e.len() >= 36 {
                protectors.push((
                    index,
                    match u16le(e, 34) {
                        0x2000 => "password",
                        0x800 => "recovery",
                        _ => "unsupported",
                    },
                ))
            }
        }
        if selected
            .as_ref()
            .is_none_or(|old| le(&old.block, 96) < le(&block, 96))
        {
            selected = Some(Metadata {
                info: Info {
                    sector_size: sector as u32,
                    size,
                    method: u16le(&block, 100),
                    protectors,
                },
                block,
                relocated,
            })
        }
    }
    let m = selected.ok_or_else(bad)?;
    if u16le(&m.block, 12) != 4 || u16le(&m.block, 14) != 4 {
        return Err(io::Error::other("仅支持已完成加密的 BitLocker 卷"));
    }
    Ok(m)
}
pub fn inspect(r: &dyn Reader, base: u64, len: u64) -> io::Result<Info> {
    Ok(metadata(r, base, len)?.info)
}
fn sha(data: &[u8]) -> Zeroizing<[u8; 32]> {
    let mut d = Sha256::digest(data);
    let mut v = Zeroizing::new([0; 32]);
    v.copy_from_slice(&d);
    d.as_mut_slice().zeroize();
    v
}
// BitLocker 规范要求的 1,048,576 轮拉伸；单元测试用短轮次验证同一路径。
const SPEC_ROUNDS: u64 = 1_048_576;
fn stretch_rounds() -> u64 {
    if cfg!(test) {
        8
    } else {
        SPEC_ROUNDS
    }
}
fn credential(input: &[u8], kind: &str, salt: &[u8]) -> io::Result<Secret> {
    if input.is_empty() || input.len() > 4096 || salt.len() != 16 {
        return Err(auth());
    }
    let text = std::str::from_utf8(input).map_err(|_| auth())?;
    let mut data = Zeroizing::new(Vec::with_capacity(2 * input.len()));
    let initial = match kind {
        "password" => {
            for c in text.encode_utf16() {
                data.extend_from_slice(&c.to_le_bytes())
            }
            sha(&sha(&data)[..])
        }
        "recovery" => {
            if text.len() != 55 && text.len() != 48 {
                return Err(auth());
            }
            let mut digits = Zeroizing::new(Vec::with_capacity(48));
            for (i, &c) in input.iter().enumerate() {
                if input.len() == 55 && i % 7 == 6 {
                    if c != b'-' {
                        return Err(auth());
                    }
                } else if c.is_ascii_digit() {
                    digits.push(c - b'0')
                } else {
                    return Err(auth());
                }
            }
            for group in digits.chunks_exact(6) {
                let mut v = Zeroizing::new(0u32);
                for &d in group {
                    *v = *v * 10 + d as u32
                }
                if !(*v).is_multiple_of(11) || *v / 11 > 65535 {
                    return Err(auth());
                }
                data.extend_from_slice(&((*v / 11) as u16).to_le_bytes())
            }
            sha(&data)
        }
        _ => return Err(io::Error::other("仅支持用户密码或 48 位恢复密码保护器")),
    };
    let mut block = Zeroizing::new([0u8; 88]);
    block[32..64].copy_from_slice(&initial[..]);
    block[64..80].copy_from_slice(salt);
    for count in 0u64..stretch_rounds() {
        block[80..].copy_from_slice(&count.to_le_bytes());
        let next = sha(&block[..]);
        block[..32].copy_from_slice(&next[..])
    }
    Ok(Zeroizing::new(block[..32].to_vec()))
}
fn authenticated(datum: &[u8], key: &[u8]) -> io::Result<(usize, Secret)> {
    if u16le(datum, 4) != 5 || !(48..=256).contains(&datum.len()) {
        return Err(bad());
    }
    let c = Ccm::<aes::Aes256, U16, U12>::new_from_slice(key).map_err(|_| auth())?;
    let mut plain = Zeroizing::new(datum[36..].to_vec());
    c.decrypt_in_place_detached(
        (&datum[8..20]).into(),
        b"",
        &mut plain[..],
        (&datum[20..36]).into(),
    )
    .map_err(|_| auth())?;
    if u16le(&plain, 0) != plain.len() || u16le(&plain, 4) != 1 {
        return Err(auth());
    }
    Ok((u16le(&plain, 8), Zeroizing::new(plain[12..].to_vec())))
}
pub fn unlock(r: &dyn Reader, base: u64, len: u64, slot: u32, input: &[u8]) -> io::Result<Volume> {
    let m = metadata(r, base, len)?;
    let id = slot as usize;
    let kind = m
        .info
        .protectors
        .iter()
        .find(|(i, _)| *i == id)
        .map(|v| v.1)
        .ok_or_else(bad)?;
    if kind == "unsupported" {
        return Err(io::Error::other(
            "该 BitLocker 保护器需要 TPM 或其他外部凭据，暂不支持",
        ));
    }
    let all = dataset(&m.block)?;
    let parts = entries(&all.get(id).ok_or_else(bad)?[36..])?;
    let stretch = parts
        .iter()
        .find(|p| u16le(p, 4) == 3 && p.len() >= 28)
        .ok_or_else(bad)?;
    let sealed = parts.iter().find(|p| u16le(p, 4) == 5).ok_or_else(bad)?;
    let data = all
        .iter()
        .find(|p| u16le(p, 2) == 3 && u16le(p, 4) == 5)
        .ok_or_else(bad)?;
    let (mode, key_len) = match m.info.method {
        0x8002 => (Mode::BitCbc, 16),
        0x8003 => (Mode::BitCbc, 32),
        0x8004 => (Mode::Xts, 32),
        0x8005 => (Mode::Xts, 64),
        _ => return Err(bad()),
    };
    let pass = credential(input, kind, &stretch[12..28])?;
    let (_, vmk) = authenticated(sealed, &pass)?;
    let (method, key) = authenticated(data, &vmk)?;
    if method != m.info.method || key.len() != key_len {
        return Err(auth());
    }
    let vol = Volume::new(
        Layout {
            start: base,
            size: m.info.size,
            sector: m.info.sector_size,
            iv: 0,
            mode,
            bitlocker: true,
            relocated: Some(m.relocated),
        },
        key,
        base + len,
    )?;
    let mut boot = Zeroizing::new([0u8; 512]);
    vol.read(r, &mut boot[..], 0)?;
    if &boot[3..11] != b"NTFS    "
        || u16le(&boot[..], 11) != m.info.sector_size as usize
        || boot[510..] != [85, 170]
    {
        return Err(io::Error::other("解锁后无法验证 NTFS 引导扇区"));
    }
    Ok(vol)
}

#[cfg(test)]
mod tests {
    use super::*;
    use aes::{cipher::KeyInit, Aes128};
    use ccm::aead::AeadInPlace;
    use xts_mode::Xts128;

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
    fn put16(b: &mut [u8], p: usize, v: u16) {
        b[p..p + 2].copy_from_slice(&v.to_le_bytes());
    }
    fn put32(b: &mut [u8], p: usize, v: u32) {
        b[p..p + 4].copy_from_slice(&v.to_le_bytes());
    }
    fn put64(b: &mut [u8], p: usize, v: u64) {
        b[p..p + 8].copy_from_slice(&v.to_le_bytes());
    }
    fn plain(method: u16, secret: &[u8]) -> Vec<u8> {
        let mut p = vec![0u8; 12 + secret.len()];
        let len = p.len() as u16;
        put16(&mut p, 0, len);
        put16(&mut p, 4, 1);
        put16(&mut p, 8, method);
        p[12..].copy_from_slice(secret);
        p
    }
    fn seal(entry_type: u16, key: &[u8], body: &[u8], nonce: [u8; 12]) -> Vec<u8> {
        let c = Ccm::<aes::Aes256, U16, U12>::new_from_slice(key).unwrap();
        let mut buf = body.to_vec();
        let tag = c
            .encrypt_in_place_detached((&nonce).into(), b"", &mut buf)
            .unwrap();
        let mut e = vec![0u8; 36 + buf.len()];
        let len = e.len() as u16;
        put16(&mut e, 0, len);
        put16(&mut e, 2, entry_type);
        put16(&mut e, 4, 5);
        e[8..20].copy_from_slice(&nonce);
        e[20..36].copy_from_slice(&tag);
        e[36..].copy_from_slice(&buf);
        e
    }
    fn stretch(salt: &[u8; 16]) -> Vec<u8> {
        let mut e = vec![0u8; 28];
        put16(&mut e, 0, 28);
        put16(&mut e, 4, 3);
        e[12..28].copy_from_slice(salt);
        e
    }
    fn protector(kind: u16, inner: &[u8]) -> Vec<u8> {
        let mut e = vec![0u8; 36 + inner.len()];
        let len = e.len() as u16;
        put16(&mut e, 0, len);
        put16(&mut e, 2, 2);
        put16(&mut e, 4, 8);
        put16(&mut e, 34, kind);
        e[36..].copy_from_slice(inner);
        e
    }
    fn xts_encrypt(key: &[u8], data: &mut [u8], iv: u128) {
        let x = Xts128::new(
            Aes128::new_from_slice(&key[..16]).unwrap(),
            Aes128::new_from_slice(&key[16..32]).unwrap(),
        );
        x.encrypt_sector(data, iv.to_le_bytes());
    }
    const META_POS: usize = 0x4000;
    const RELOC: usize = 4096;
    const SIZE: usize = 65536;
    fn image(password: &[u8], fvek: &[u8; 32], boot: &[u8; 512], sector1: &[u8; 512]) -> Vec<u8> {
        let mut img = vec![0u8; 2 * SIZE];
        // 重定位区域：物理 4096 处是原 NTFS 引导扇区密文。
        let mut b = *boot;
        xts_encrypt(fvek, &mut b, (RELOC / 512) as u128);
        img[RELOC..RELOC + 512].copy_from_slice(&b);
        // 物理 512 处是逻辑扇区 1。
        let mut b1 = *sector1;
        xts_encrypt(fvek, &mut b1, 1u128);
        img[512..1024].copy_from_slice(&b1);

        let salt = [0x66u8; 16];
        let pass = credential(password, "password", &salt).unwrap();
        let vmk = [0x21u8; 32];
        let sealed_vmk = seal(
            0,
            &pass,
            &plain(0x2000, &vmk),
            [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12],
        );
        let sealed_fvek = seal(
            3,
            &vmk,
            &plain(0x8004, fvek),
            [12, 11, 10, 9, 8, 7, 6, 5, 4, 3, 2, 1],
        );
        let mut inner = stretch(&salt);
        inner.extend_from_slice(&sealed_vmk);
        let unsupported = protector(0x1000, &[]);
        let password_protector = protector(0x2000, &inner);
        let mut dataset = unsupported;
        dataset.extend_from_slice(&password_protector);
        dataset.extend_from_slice(&sealed_fvek);

        let mut block = vec![0u8; 1024 + 8];
        block[..8].copy_from_slice(b"-FVE-FS-");
        put16(&mut block, 8, 1024 / 16);
        put16(&mut block, 10, 2);
        put16(&mut block, 12, 4);
        put16(&mut block, 14, 4);
        put64(&mut block, 16, SIZE as u64);
        put32(&mut block, 28, 1);
        put64(&mut block, 56, RELOC as u64);
        let mut boot_hdr = [0u8; 512];
        let fve = b"-FVE-FS-";
        boot_hdr[3..11].copy_from_slice(fve);
        put16(&mut boot_hdr, 11, 512);
        for off in [176, 184, 192] {
            put64(&mut boot_hdr, off, META_POS as u64);
        }
        block[32..56].copy_from_slice(&boot_hdr[176..200]);
        put32(&mut block, 64, (48 + dataset.len()) as u32);
        put32(&mut block, 72, 48);
        put32(&mut block, 96, 1);
        put16(&mut block, 100, 0x8004);
        block[112..112 + dataset.len()].copy_from_slice(&dataset);
        let crc = crc32fast::hash(&block[..1024]);
        put32(&mut block, 1024 + 4, crc);
        img[META_POS..META_POS + block.len()].copy_from_slice(&block);
        img[..512].copy_from_slice(&boot_hdr);
        img
    }
    fn ntfs_boot(sector: u16, cluster: u8, lcn: u64) -> [u8; 512] {
        let mut b = [0u8; 512];
        b[3..11].copy_from_slice(b"NTFS    ");
        put16(&mut b, 11, sector);
        b[13] = cluster;
        put64(&mut b, 40, (SIZE as u64) / sector as u64 - 1);
        put64(&mut b, 48, lcn);
        b[64] = (-10i8) as u8;
        b[510..].copy_from_slice(&[85, 170]);
        b
    }

    #[test]
    fn detect_and_reject_invalid_boot_headers() {
        let mut b = [0u8; 512];
        assert!(!detect(&b));
        b[3..11].copy_from_slice(b"-FVE-FS-");
        put16(&mut b, 11, 512);
        put64(&mut b, 176, META_POS as u64);
        assert!(detect(&b));
        put16(&mut b, 11, 256);
        assert!(!detect(&b));
        put16(&mut b, 11, 4096);
        put64(&mut b, 176, 0);
        assert!(!detect(&b));
    }

    #[test]
    fn credential_rejects_malformed_inputs_before_stretching() {
        let salt = [0u8; 16];
        assert!(credential(b"", "password", &salt).is_err());
        assert!(credential(&[0xff, 0xfe], "password", &salt).is_err());
        assert!(credential(&vec![b'a'; 4097], "password", &salt).is_err());
        assert!(credential(b"12345", "recovery", &salt).is_err());
        // 长度或分隔符位置非法时必须在拉伸前拒绝。
        assert!(credential(
            b"123456789012345678901234567890123456789012345678901234",
            "recovery",
            &salt
        )
        .is_err());
        assert!(credential(
            b"000000-000000-000000-000000-000000-000000-000000-0000000",
            "recovery",
            &salt
        )
        .is_err());
        assert_eq!(SPEC_ROUNDS, 1_048_576);
    }

    #[test]
    fn unlocks_synthetic_xts_volume_and_rejects_other_protectors() {
        let fvek = [0x42u8; 32];
        let boot = ntfs_boot(512, 8, 1024);
        let sector1 = [0x99u8; 512];
        let img = image(b"correct-pw", &fvek, &boot, &sector1);
        let disk = Mem(img.clone());
        let info = inspect(&disk, 0, img.len() as u64).unwrap();
        assert_eq!(info.sector_size, 512);
        assert_eq!(info.size, SIZE as u64);
        assert_eq!(info.method, 0x8004);
        assert_eq!(info.protectors, vec![(0, "unsupported"), (1, "password")]);
        // 不支持的 TPM 保护器快速拒绝。
        assert!(unlock(&disk, 0, img.len() as u64, 0, b"correct-pw")
            .err()
            .unwrap()
            .to_string()
            .contains("TPM"));
        // 错误槽号与错误口令。
        assert!(unlock(&disk, 0, img.len() as u64, 9, b"correct-pw").is_err());
        assert!(unlock(&disk, 0, img.len() as u64, 1, b"bad-password").is_err());
        // 正确口令解锁并读取重定位后的 NTFS 引导扇区与后续扇区。
        let vol = unlock(&disk, 0, img.len() as u64, 1, b"correct-pw").unwrap();
        let mut out = vec![0u8; 1024];
        vol.read(&disk, &mut out, 0).unwrap();
        assert_eq!(&out[..512], &boot);
        assert_eq!(&out[512..], &sector1);

        // 篡改元数据 CRC 或加密状态。
        let mut bad = img.clone();
        bad[META_POS + 1024 + 4] ^= 1;
        assert!(inspect(&Mem(bad), 0, img.len() as u64).is_err());
        let mut bad = img;
        put16(&mut bad[META_POS..], 12, 3);
        let crc = crc32fast::hash(&bad[META_POS..META_POS + 1024]);
        put32(&mut bad, META_POS + 1024 + 4, crc);
        assert!(inspect(&Mem(bad), 0, (2 * SIZE) as u64)
            .err()
            .unwrap()
            .to_string()
            .contains("已完成"));
    }
}
