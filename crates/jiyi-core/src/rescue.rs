//! Fault-tolerant copying. The caller durably publishes checkpoints after
//! checking the original medium. Wait for its acknowledgement before writing
//! beyond a reported prefix, so cancellation can keep exactly that prefix.
use super::*;
use std::io::{BufRead, Write};

const BLOCK: usize = 4096;
const MAX_FAILURE: usize = 16 * BLOCK;

fn attempt(
    read: &mut impl FnMut(&mut [u8], u64) -> io::Result<usize>,
    buf: &mut [u8],
    offset: u64,
) -> io::Result<bool> {
    loop {
        match read(buf, offset) {
            Ok(n) => return Ok(n == buf.len()),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) if e.raw_os_error() == Some(libc::EIO) => return Ok(false),
            Err(e) => return Err(e),
        }
    }
}

#[derive(Default)]
struct Progress {
    failed: usize,
    gaps: Vec<(u64, usize)>,
}
impl Progress {
    fn fill(
        &mut self,
        mut read: impl FnMut(&mut [u8], u64) -> io::Result<usize>,
        buf: &mut [u8],
        pos: u64,
    ) -> io::Result<usize> {
        self.gaps.clear();
        if attempt(&mut read, buf, pos)? {
            self.failed = 0;
            return Ok(buf.len());
        }
        let large = buf.len() > BLOCK;
        let mut done = 0;
        for chunk in buf.chunks_mut(BLOCK) {
            let offset = pos + done as u64;
            done += chunk.len();
            if (large && attempt(&mut read, chunk, offset)?) || attempt(&mut read, chunk, offset)? {
                self.failed = 0;
                continue;
            }
            chunk.fill(0);
            self.gaps.push((offset, chunk.len()));
            self.failed += chunk.len();
            if self.failed >= MAX_FAILURE {
                break;
            }
        }
        Ok(done)
    }
}

pub fn copy(args: &[String], size: u64, view: Option<disk::View>) -> Result<()> {
    let source = imaging::read_only(args.get(3), view)?;
    let target = args.get(4).ok_or("缺少镜像句柄")?.parse::<i32>()?;
    let output = imaging::new_output(&source, target, libc::O_RDWR)?;
    let mut control = io::stdin().lock();
    let mut line = Vec::new();
    control
        .by_ref()
        .take((2 * MIB + 1) as u64)
        .read_until(b'\n', &mut line)?;
    if line.len() > 2 * MIB {
        return Err("续作范围过多".into());
    }
    let (prefix, mut gaps): (u64, Vec<(u64, u64)>) = serde_json::from_slice(&line)?;
    if prefix > size || gaps.len() > 32_000 {
        return Err("续作进度无效".into());
    }
    let old = if prefix > 0 {
        let fd = args.get(5).ok_or("缺少原镜像句柄")?.parse::<i32>()?;
        if fd < 3
            || fd == target
            || fd == args.get(3).ok_or("缺少来源句柄")?.parse::<i32>()?
            || unsafe { libc::fcntl(fd, libc::F_GETFL) } & libc::O_ACCMODE != libc::O_RDONLY
        {
            return Err("需要只读断点文件".into());
        }
        let file = unsafe { File::from_raw_fd(fd) };
        if !file.metadata()?.is_file() || file.metadata()?.len() < prefix {
            return Err("断点文件长度异常".into());
        }
        Some(file)
    } else {
        None
    };
    let mut previous = 0;
    for &(start, n) in &gaps {
        if start < previous || n == 0 || n > prefix.saturating_sub(start) {
            return Err("无效的续作区间".into());
        }
        previous = start + n;
    }
    gaps.push((prefix, size - prefix));
    let mut buffer = vec![0; MIB];
    let mut progress = Progress::default();
    let mut pos = 0;
    let mut digest = Sha256::new();
    for (start, len) in gaps {
        let end = start + len;
        while pos < end {
            let reuse = pos < start;
            let n = if reuse { start - pos } else { end - pos };
            let data = &mut buffer[..n.min(MIB as u64) as usize];
            let used = if reuse {
                old.as_ref().ok_or("缺少旧镜像")?.read_exact_at(data, pos)?;
                progress = Progress::default();
                data.len()
            } else {
                progress.fill(
                    |bytes, off| match &source {
                        disk::Disk::Raw(file) => file.read_at(bytes, off),
                        view => view.read_exact_at(bytes, off).map(|_| bytes.len()),
                    },
                    data,
                    pos,
                )?
            };
            let bytes = &data[..used];
            if bytes.iter().any(|&x| x != 0) {
                output.write_all_at(bytes, pos)?;
            }
            digest.update(bytes);
            pos += used as u64;
            println!(
                "{}",
                json!({"offset":pos,"gaps":progress.gaps,"sha256":format!("{:x}",digest.clone().finalize())})
            );
            io::stdout().flush()?;
            let mut ack = [0];
            control.read_exact(&mut ack)?;
            if ack[0] != b'+' || progress.failed >= MAX_FAILURE {
                return Ok(());
            }
        }
    }
    output.set_len(size)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn retry_is_bounded_and_short_reads_are_zeroed() {
        let mut state = Progress::default();
        let mut buf = vec![1; MIB];
        let mut attempts = Vec::new();
        let n = state
            .fill(
                |bytes, off| {
                    if off <= 8192 && off + bytes.len() as u64 > 8192 {
                        attempts.push(bytes.len());
                        Err(io::Error::from_raw_os_error(libc::EIO))
                    } else {
                        Ok(bytes.len())
                    }
                },
                &mut buf,
                0,
            )
            .unwrap();
        assert_eq!(n, MIB);
        assert_eq!(attempts, [MIB, BLOCK, BLOCK]);
        assert_eq!(state.gaps, [(8192, BLOCK)]);
        assert!(buf[8192..12288].iter().all(|&x| x == 0));
        assert_eq!(state.fill(|_, _| Ok(0), &mut buf, 0).unwrap(), MAX_FAILURE);
        assert_eq!(state.gaps.len(), 16);
        assert!(state
            .fill(
                |_, _| Err(io::Error::from_raw_os_error(libc::ENODEV)),
                &mut buf,
                0
            )
            .is_err());
    }
}
