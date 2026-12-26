//! Sector reader for legitimately unlocked volumes. Layout has only public
//! geometry. The volume key lives in Zeroizing memory; workers receive it over
//! an inherited private socket (view.layers[].key_fd) and never in JSON.
use crate::discover::Reader;
use aes::{
    cipher::{BlockDecrypt, BlockEncrypt, KeyInit},
    Aes128, Aes256,
};
use sha2::{Digest, Sha256};
use std::io::{self, Read};
use xts_mode::Xts128;
use zeroize::{Zeroize, Zeroizing};
/// Read directly into zeroizing storage without a buffered stdin copy.
#[cfg(unix)]
pub fn credential_stdin() -> io::Result<Secret> {
    use std::os::fd::FromRawFd;
    if unsafe { libc::isatty(0) } == 1 {
        return Err(io::Error::other(
            "请通过无回显的标准输入管道传入凭据，以 EOF 结束",
        ));
    }
    let fd = unsafe { libc::fcntl(0, libc::F_DUPFD_CLOEXEC, 3) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    password(unsafe { std::fs::File::from_raw_fd(fd) })
}
pub type Secret = Zeroizing<Vec<u8>>;
pub fn password(mut r: impl Read) -> io::Result<Secret> {
    let mut buf = Zeroizing::new(vec![0; 4097]);
    let mut n = 0;
    while n < buf.len() {
        let got = r.read(&mut buf[n..])?;
        if got == 0 {
            break;
        }
        n += got
    }
    if n == 0 || n > 4096 {
        return Err(io::Error::other("凭据长度无效"));
    }
    buf.truncate(n);
    Ok(buf)
}
#[derive(Clone, Copy, serde::Serialize, serde::Deserialize)]
pub enum Mode {
    Xts,
    Essiv,
    BitCbc,
}
impl Mode {
    pub fn luks(s: &str) -> Option<Self> {
        match s {
            "aes-xts-plain64" => Some(Self::Xts),
            "aes-cbc-essiv:sha256" => Some(Self::Essiv),
            _ => None,
        }
    }
}
#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct Layout {
    pub start: u64,
    pub size: u64,
    pub sector: u32,
    pub iv: u64,
    pub mode: Mode,
    pub bitlocker: bool,
    pub relocated: Option<(u64, u64)>,
}
pub struct Volume {
    pub layout: Layout,
    key: Secret,
    cipher: Cipher,
}
fn invalid() -> io::Error {
    io::Error::other("加密卷参数或扇区边界无效")
}
enum Cipher {
    X128(Xts128<Aes128>),
    X256(Xts128<Aes256>),
    C128(Aes128, Option<Aes256>),
    C256(Aes256, Option<Aes256>),
}
fn cbc<
    C: BlockEncrypt + BlockDecrypt + aes::cipher::BlockSizeUser<BlockSize = aes::cipher::consts::U16>,
>(
    aes: &C,
    essiv: &Option<Aes256>,
    mut iv: [u8; 16],
    sector: &mut [u8],
) {
    match essiv {
        Some(c) => c.encrypt_block((&mut iv).into()),
        None => aes.encrypt_block((&mut iv).into()),
    }
    for chunk in sector.chunks_exact_mut(16) {
        let mut block = [0u8; 16];
        block.copy_from_slice(chunk);
        aes.decrypt_block((&mut *chunk).into());
        for (v, b) in chunk.iter_mut().zip(iv) {
            *v ^= b
        }
        iv = block
    }
    iv.zeroize()
}
impl Volume {
    pub fn new(l: Layout, key: Secret, parent: u64) -> io::Result<Self> {
        let s = l.sector as u64;
        if !matches!(s, 512 | 1024 | 2048 | 4096)
            || l.bitlocker != l.relocated.is_some()
            || l.bitlocker && matches!(l.mode, Mode::Essiv)
            || !l.bitlocker && matches!(l.mode, Mode::BitCbc)
            || l.size < s
            || !l.size.is_multiple_of(s)
            || !l.start.is_multiple_of(512)
            || l.size > parent.saturating_sub(l.start)
            || l.iv.checked_add(l.size / 512).is_none()
        {
            return Err(invalid());
        }
        if let Some((p, n)) = l.relocated {
            if !l.bitlocker || p % s != 0 || n % s != 0 || n > l.size || p > l.size - n {
                return Err(invalid());
            }
        }
        let a128 = |k: &[u8]| Aes128::new_from_slice(k).map_err(|_| invalid());
        let a256 = |k: &[u8]| Aes256::new_from_slice(k).map_err(|_| invalid());
        let cipher = match (l.mode, key.len()) {
            (Mode::Xts, 32) => Cipher::X128(Xts128::new(a128(&key[..16])?, a128(&key[16..])?)),
            (Mode::Xts, 64) => Cipher::X256(Xts128::new(a256(&key[..32])?, a256(&key[32..])?)),
            (Mode::Essiv | Mode::BitCbc, 16 | 32) => {
                let salt = if matches!(l.mode, Mode::Essiv) {
                    let mut d = Sha256::digest(&key);
                    let c = a256(&d);
                    d.as_mut_slice().zeroize();
                    Some(c?)
                } else {
                    None
                };
                if key.len() == 16 {
                    Cipher::C128(a128(&key)?, salt)
                } else {
                    Cipher::C256(a256(&key)?, salt)
                }
            }
            _ => return Err(invalid()),
        };
        Ok(Self {
            layout: l,
            key,
            cipher,
        })
    }
    #[cfg(unix)]
    pub fn key(&self) -> &[u8] {
        &self.key
    }
    pub fn read(&self, r: &dyn Reader, mut b: &mut [u8], mut p: u64) -> io::Result<()> {
        let l = &self.layout;
        if p > l.size || b.len() as u64 > l.size - p {
            return Err(invalid());
        }
        let unit = l.sector as u64;
        let mut tmp = Zeroizing::new([0u8; 4096]);
        let sector = &mut tmp[..unit as usize];
        while !b.is_empty() {
            let off = p % unit;
            let mut pos = p - off;
            if let Some((start, n)) = l.relocated {
                if pos < n {
                    pos += start
                }
            }
            r.read_exact_at(sector, l.start + pos)?;
            let number = if matches!(l.mode, Mode::BitCbc) {
                pos
            } else if l.bitlocker {
                pos / unit
            } else {
                // dm-crypt plain64 counts 512-byte units even on 4 KiB
                // LUKS2 volumes (iv_large_sectors is a separate dm option).
                l.iv + pos / 512
            };
            let tweak = (number as u128).to_le_bytes();
            match &self.cipher {
                Cipher::X128(c) => c.decrypt_sector(sector, tweak),
                Cipher::X256(c) => c.decrypt_sector(sector, tweak),
                Cipher::C128(c, e) => cbc(c, e, tweak, sector),
                Cipher::C256(c, e) => cbc(c, e, tweak, sector),
            }
            let take = (unit - off).min(b.len() as u64) as usize;
            b[..take].copy_from_slice(&sector[off as usize..off as usize + take]);
            b = &mut b[take..];
            p += take as u64
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aes::cipher::{generic_array::GenericArray, BlockEncrypt, KeyInit};
    use sha2::{Digest, Sha256};
    use xts_mode::Xts128;

    struct Mem(Vec<u8>);
    impl Reader for Mem {
        fn read_exact_at(&self, buf: &mut [u8], pos: u64) -> io::Result<()> {
            let at = pos as usize;
            let end = at + buf.len();
            if end > self.0.len() {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            buf.copy_from_slice(&self.0[at..end]);
            Ok(())
        }
    }
    fn layout(start: u64, size: u64, sector: u32, mode: Mode, bitlocker: bool) -> Layout {
        Layout {
            start,
            size,
            sector,
            iv: 7,
            mode,
            bitlocker,
            relocated: None,
        }
    }
    fn essiv_enc<C>(key: &[u8], salt: &Option<Aes256>, mut iv: [u8; 16], data: &mut [u8])
    where
        C: BlockEncrypt
            + KeyInit
            + aes::cipher::BlockSizeUser<BlockSize = aes::cipher::consts::U16>,
    {
        // 用与实现相同的方式初始化 IV，再按标准 CBC 加密。
        let cipher = C::new_from_slice(key).unwrap();
        match salt {
            Some(s) => s.encrypt_block(GenericArray::from_mut_slice(&mut iv)),
            None => cipher.encrypt_block(GenericArray::from_mut_slice(&mut iv)),
        }
        for chunk in data.chunks_exact_mut(16) {
            let mut block = [0u8; 16];
            block.copy_from_slice(chunk);
            for (v, b) in block.iter_mut().zip(iv) {
                *v ^= b
            }
            cipher.encrypt_block(GenericArray::from_mut_slice(&mut block));
            chunk.copy_from_slice(&block);
            iv = block;
        }
    }
    fn salt(key: &[u8]) -> Option<Aes256> {
        Some(Aes256::new_from_slice(&Sha256::digest(key)).unwrap())
    }

    #[test]
    fn credential_read_failure_does_not_return_a_partial_value() {
        struct Interrupted;
        impl Read for Interrupted {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                Err(io::Error::other("read failed"))
            }
        }
        let short = io::Cursor::new([42; 11]);
        let err = password(short.chain(Interrupted)).unwrap_err();
        assert_eq!(err.to_string(), "read failed");
    }

    #[test]
    fn password_reader_enforces_length_bounds() {
        assert!(password(io::Cursor::new(Vec::<u8>::new())).is_err());
        let max = vec![b'x'; 4096];
        assert_eq!(password(io::Cursor::new(&max)).unwrap().len(), 4096);
        assert!(password(io::Cursor::new(vec![b'x'; 4097])).is_err());
        assert_eq!(
            password(io::Cursor::new(b"secret")).unwrap().as_slice(),
            b"secret"
        );
    }

    #[test]
    fn layout_validation_rejects_impossible_geometry() {
        let key = Secret::new(vec![0u8; 32]);
        assert!(Volume::new(layout(0, 4096, 512, Mode::Xts, false), key.clone(), 4096).is_ok());
        for bad in [
            layout(0, 4096, 256, Mode::Xts, false),
            layout(0, 4095, 512, Mode::Xts, false),
            layout(1, 4096, 512, Mode::Xts, false),
            layout(4096, 4096, 512, Mode::Xts, false),
            layout(0, 4096, 512, Mode::Essiv, true),
            layout(0, 4096, 512, Mode::BitCbc, false),
        ] {
            assert!(Volume::new(bad, key.clone(), 4096).is_err());
        }
        // XTS needs 32/64 bytes; CBC needs 16/32 bytes.
        assert!(Volume::new(
            layout(0, 4096, 512, Mode::Xts, false),
            Secret::new(vec![0; 16]),
            4096
        )
        .is_err());
        assert!(Volume::new(
            layout(0, 4096, 512, Mode::Xts, false),
            Secret::new(vec![0; 48]),
            4096
        )
        .is_err());
        assert!(Volume::new(
            layout(0, 4096, 512, Mode::Essiv, false),
            Secret::new(vec![0; 48]),
            4096
        )
        .is_err());
        // Relocated region rules.
        let mut l = layout(0, 4096, 512, Mode::Xts, true);
        l.relocated = Some((4096, 1024));
        assert!(Volume::new(l, key, 4096).is_err());
    }

    #[test]
    fn xts_128_and_256_decrypt_with_sector_tweaks() {
        for key_len in [32usize, 64] {
            let key = Secret::new((0..key_len).map(|i| (i * 17 + 3) as u8).collect());
            let mut plain = vec![0u8; 4096];
            for (i, b) in plain.iter_mut().enumerate() {
                *b = (i * 37 + 11) as u8
            }
            let mut cipher = plain.clone();
            if key_len == 32 {
                let x = Xts128::new(
                    Aes128::new_from_slice(&key[..16]).unwrap(),
                    Aes128::new_from_slice(&key[16..]).unwrap(),
                );
                for (i, chunk) in cipher.chunks_exact_mut(512).enumerate() {
                    x.encrypt_sector(chunk, (7u128 + i as u128).to_le_bytes());
                }
            } else {
                let x = Xts128::new(
                    Aes256::new_from_slice(&key[..32]).unwrap(),
                    Aes256::new_from_slice(&key[32..]).unwrap(),
                );
                for (i, chunk) in cipher.chunks_exact_mut(512).enumerate() {
                    x.encrypt_sector(chunk, (7u128 + i as u128).to_le_bytes());
                }
            }
            let mut disk = vec![0u8; 8192];
            disk[1024..1024 + 4096].copy_from_slice(&cipher);
            let vol = Volume::new(layout(1024, 4096, 512, Mode::Xts, false), key, 8192).unwrap();
            let mut out = vec![0u8; 4096];
            vol.read(&Mem(disk.clone()), &mut out, 0).unwrap();
            assert_eq!(out, plain);
            let mut odd = vec![0u8; 700];
            vol.read(&Mem(disk.clone()), &mut odd, 900).unwrap();
            assert_eq!(odd, plain[900..1600]);
            assert!(vol.read(&Mem(disk), &mut vec![0; 4097], 0).is_err());
        }
    }

    #[test]
    fn luks2_large_sectors_use_dm_crypt_plain64_offsets() {
        let key = Secret::new((0..32).collect());
        let xts = Xts128::new(
            Aes128::new_from_slice(&key[..16]).unwrap(),
            Aes128::new_from_slice(&key[16..]).unwrap(),
        );
        let plain: Vec<_> = (0..12288).map(|i| (i % 251) as u8).collect();
        let mut disk = plain.clone();
        for (chunk, number) in disk.chunks_exact_mut(4096).zip([0u128, 8, 16]) {
            xts.encrypt_sector(chunk, number.to_le_bytes());
        }
        let mut geometry = layout(0, 12288, 4096, Mode::Xts, false);
        geometry.iv = 0;
        let vol = Volume::new(geometry, key, 12288).unwrap();
        let mut out = vec![0; 5000];
        vol.read(&Mem(disk), &mut out, 5000).unwrap();
        assert_eq!(out, plain[5000..10000]);
    }

    #[test]
    fn cbc_essiv_decrypts_partial_sectors() {
        for key_len in [16usize, 32] {
            let key = Secret::new((0..key_len).map(|i| (i * 5 + 1) as u8).collect());
            let mut plain = vec![0u8; 1024];
            for (i, b) in plain.iter_mut().enumerate() {
                *b = (i * 19 + 7) as u8
            }
            let mut cipher = plain.clone();
            let salt = salt(&key);
            for (i, chunk) in cipher.chunks_exact_mut(512).enumerate() {
                let iv = (7u128 + i as u128).to_le_bytes();
                if key_len == 16 {
                    essiv_enc::<Aes128>(&key, &salt, iv, chunk);
                } else {
                    essiv_enc::<Aes256>(&key, &salt, iv, chunk);
                }
            }
            let mut disk = vec![0u8; 4096];
            disk[512..1536].copy_from_slice(&cipher);
            let vol = Volume::new(layout(512, 1024, 512, Mode::Essiv, false), key, 4096).unwrap();
            let mut out = vec![0u8; 1024];
            vol.read(&Mem(disk.clone()), &mut out, 0).unwrap();
            assert_eq!(out, plain);
            let mut odd = vec![0u8; 300];
            vol.read(&Mem(disk), &mut odd, 300).unwrap();
            assert_eq!(odd, plain[300..600]);
        }
    }

    #[test]
    fn bitlocker_cbc_reads_relocated_boot_region() {
        let key = Secret::new(vec![0x33; 32]);
        let mut plain = vec![0u8; 1536];
        for (i, b) in plain.iter_mut().enumerate() {
            *b = (i * 13 + 9) as u8
        }
        // 逻辑 0 扇区映射到物理 1024，tweak=1024；逻辑 512 物理 512，tweak=512。
        let mut boot = plain[..512].to_vec();
        essiv_enc::<Aes256>(&key, &None, 1024u128.to_le_bytes(), &mut boot);
        let mut second = plain[512..1024].to_vec();
        essiv_enc::<Aes256>(&key, &None, 512u128.to_le_bytes(), &mut second);
        let mut disk = vec![0u8; 2048];
        disk[1024..1536].copy_from_slice(&boot);
        disk[512..1024].copy_from_slice(&second);
        let mut l = layout(0, 1536, 512, Mode::BitCbc, true);
        l.relocated = Some((1024, 512));
        let vol = Volume::new(l, key, 2048).unwrap();
        let mut out = vec![0u8; 1024];
        vol.read(&Mem(disk.clone()), &mut out, 0).unwrap();
        assert_eq!(out, plain[..1024]);
        let mut tail = vec![0u8; 512];
        vol.read(&Mem(disk), &mut tail, 1024).unwrap();
        assert_eq!(tail, plain[..512]);
    }
}
