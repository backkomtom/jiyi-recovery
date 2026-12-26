use super::*;
use engine::{command, pass, send, Input, Process};
use jiyi_core::{RESCUE_FORMAT, RESCUE_SCHEMA};

#[derive(Serialize, Deserialize, Debug)]
#[serde(deny_unknown_fields)]
pub struct Map {
    schema: String,
    format: u8,
    pub(crate) size: u64,
    source: String,
    pub offset: u64,
    pub gaps: Vec<(u64, u64)>,
    modified: Option<i64>,
    pub sha256: String,
}
impl Map {
    // Hash the typed fields in their declared order, excluding the checksum.
    pub fn seal(&self) -> Result<String> {
        Ok(hex(serde_json::to_vec(self)?))
    }
    fn checkpoint(&self, f: &File, path: &Path) -> Result<()> {
        f.set_len(self.offset)?;
        f.sync_all()?;
        let mut data = json!(self);
        data["checksum"] = json!(self.seal()?);
        replace_json(path, &data)
    }
}
pub fn load(path: &Path) -> Result<Map> {
    let mut v = read_json(path, 2 * MIB)?;
    if v["schema"] != RESCUE_SCHEMA || v["format"] != RESCUE_FORMAT {
        return Err("请选择辑佚数据恢复生成的 v1 容错镜像续作记录。".into());
    }
    let seal = v
        .as_object_mut()
        .and_then(|m| m.remove("checksum"))
        .ok_or("缺少续作校验值")?;
    let m: Map = serde_json::from_value(v)?;
    if m.size == 0
        || m.offset > m.size
        || m.gaps.len() > 32000
        || !valid_hash(&m.source)
        || !valid_hash(&m.sha256)
        || seal != m.seal()?
    {
        return Err("续作记录校验失败".into());
    }
    let mut end = 0;
    for &(p, n) in &m.gaps {
        if p < end || n == 0 || n > m.offset.saturating_sub(p) {
            return Err("缺失区间无效".into());
        }
        end = p + n
    }
    Ok(m)
}
pub fn gaps(path: &Path) -> Result<Value> {
    let m = load(path)?;
    engine::json_input("gap-map", &serde_json::to_vec(&m)?)
}
fn image_pass(file: &dyn Input, size: u64, out: Option<&File>) -> Result<String> {
    let mut cmd = command(if out.is_some() {
        "image-copy"
    } else {
        "image-verify"
    })?;
    cmd.arg(size.to_string()).stdout(Stdio::piped());
    file.attach(&mut cmd, true)?;
    if let Some(f) = out {
        pass(&mut cmd, f)
    }
    let mut proc = Process::spawn(&mut cmd)?;
    let mut hash = String::new();
    for line in proc.output().lines() {
        running()?;
        let row: Value = serde_json::from_str(&line?)?;
        if let Some(v) = row["position"].as_u64() {
            POSITION.store(v, Relaxed)
        }
        hash = field(&row, "sha256").into();
    }
    proc.finish()?;
    if !valid_hash(&hash) {
        return Err("镜像摘要无效".into());
    }
    Ok(hash)
}
fn stable(src: &mut Source) -> Result<()> {
    src.check()?;
    if src.was_writable || src.drift {
        return Err("容错镜像需要稳定来源，请先卸载相关分区或使用 Live 环境".into());
    }
    Ok(())
}
struct Resume {
    file: File,
    metadata: fs::Metadata,
    start: Value,
}

// Validate the saved work before creating a new output directory or image.
fn prepare_resume(src: &Source, path: &Path) -> Result<Option<Resume>> {
    let prev = load(path)?;
    if prev.size != src.size || prev.modified != src.modified() || prev.source != src.identity {
        return Err("续作记录与来源不匹配".into());
    }
    if prev.offset == 0 {
        return Ok(None);
    }
    let file = regular(&path.with_file_name("rescue.img.partial"))?;
    let metadata = file.metadata()?;
    if metadata.len() < prev.offset
        || transfer(&file, prev.offset, &[(0, prev.offset)], None)? != prev.sha256
        || stamp(&file.metadata()?) != stamp(&metadata)
    {
        return Err("镜像断点校验失败".into());
    }
    Ok(Some(Resume {
        file,
        metadata,
        start: json!([prev.offset, prev.gaps]),
    }))
}

fn rescue(src: &mut Source, out: &File, map: &Path, resume: Option<Resume>) -> Result<String> {
    stable(src)?;
    let mut m = Map {
        schema: RESCUE_SCHEMA.into(),
        format: RESCUE_FORMAT,
        size: src.size,
        source: src.identity.clone(),
        offset: 0,
        gaps: vec![],
        modified: src.modified(),
        sha256: hex([]),
    };
    let mut cmd = command("rescue-copy")?;
    cmd.arg(src.size.to_string());
    src.file.attach(&mut cmd, false)?;
    pass(&mut cmd, out);
    if let Some(prev) = &resume {
        pass(&mut cmd, &prev.file)
    }
    let result = (|| -> Result<()> {
        let mut proc = Process::spawn(cmd.stdin(Stdio::piped()).stdout(Stdio::piped()))?;
        let mut input = proc.input();
        if let Some(prev) = &resume {
            send(&mut input, &prev.start)?;
        } else {
            send(&mut input, &json!([0, []]))?;
        }
        let mut last = 0;
        for line in proc.output().lines() {
            let step: Value = serde_json::from_str(&line?)?;
            let end = number(&step, "offset");
            if end <= m.offset
                || end > src.size
                || end - m.offset > MIB
                || !valid_hash(field(&step, "sha256"))
            {
                return Err("容错进度异常".into());
            }
            let gaps: Vec<(u64, u64)> = serde_json::from_value(step["gaps"].clone())?;
            if gaps.len() + m.gaps.len() > 32000 {
                return Err("缺失区间过多".into());
            }
            for (p, n) in gaps {
                if let Some(last) = m.gaps.last_mut() {
                    if last.0 + last.1 == p {
                        last.1 += n;
                        continue;
                    }
                }
                m.gaps.push((p, n))
            }
            m.offset = end;
            m.sha256 = field(&step, "sha256").into();
            POSITION.store(end, Relaxed);
            if m.gaps.last().is_some_and(|v| v.1 >= 65536) {
                return Err("连续多个块无法读取，请检查设备健康".into());
            }
            running()?;
            if end - last >= 64 * MIB {
                stable(src)?;
                m.checkpoint(out, map)?;
                last = end
            }
            input.write_all(b"+")?;
        }
        drop(input);
        proc.finish()?;
        if let Some(prev) = &resume {
            if stamp(&prev.file.metadata()?) != stamp(&prev.metadata) {
                return Err("镜像在续作期间被改动".into());
            }
        }
        stable(src)?;
        if m.offset != src.size || !m.gaps.is_empty() {
            return Err(format!("镜像未完成，缺失 {} 个区间", m.gaps.len()).into());
        }
        Ok(())
    })();
    m.checkpoint(out, map)?;
    result?;
    Ok(m.sha256)
}
pub fn image(
    src: &mut Source,
    target: &Target,
    rescue_mode: bool,
    resume: Option<&Path>,
) -> Result<PathBuf> {
    target.check(src)?;
    if rescue_mode {
        stable(src)?;
    } else {
        src.check()?;
    }
    let resume = match resume {
        Some(path) if rescue_mode => prepare_resume(src, path)?,
        Some(_) => return Err("续作记录仅用于容错镜像".into()),
        None => None,
    };
    space(&target.dir, src.size)?;
    TOTAL.store(src.size, Relaxed);
    let folder = private_dir(&target.dir, "jiyi-image")?;
    let name = if rescue_mode {
        "rescue.img"
    } else {
        "disk.img"
    };
    let temp = folder.join(format!("{name}.partial"));
    let path = folder.join(name);
    let map = folder.join("rescue.map.json");
    let out = match OpenOptions::new()
        .write(true)
        .read(rescue_mode)
        .create_new(true)
        .open(&temp)
    {
        Ok(file) => file,
        Err(error) => {
            let _ = fs::remove_dir(&folder);
            return Err(error.into());
        }
    };
    if rescue_mode {
        let hash = rescue(src, &out, &map, resume).map_err(|cause| OutputError {
            path: map.clone(),
            message: "容错镜像未完成，请检查续作记录",
            cause,
        })?;
        verify_image(&out, &temp, src.size, &hash).map_err(|cause| OutputError {
            path: map.clone(),
            message: "保留容错镜像和续作记录",
            cause,
        })?;
        stable(src)?;
        publish(&temp, &path)?;
        fs::remove_file(map)?;
    } else {
        ordinary_image(&folder, &temp, &out, || {
            let hash = image_pass(&src.file, src.size, Some(&out))?;
            verify_image(&out, &temp, src.size, &hash)?;
            src.check()?;
            running()?;
            publish(&temp, &path)
        })?;
    }
    Ok(path)
}

fn verify_image(out: &File, temp: &Path, size: u64, hash: &str) -> Result<()> {
    out.sync_all()?;
    let read = regular(temp)?;
    if stamp(&read.metadata()?) != stamp(&out.metadata()?)
        || read.metadata()?.len() != size
        || image_pass(&read, size, None)? != hash
        || stamp(&read.metadata()?) != stamp(&temp.symlink_metadata()?)
    {
        return Err("镜像完整回读校验失败".into());
    }
    Ok(())
}

// 只移除本次创建且仍指向同一 inode 的临时文件。容错模式的断点另行保留。
fn ordinary_image(
    folder: &Path,
    temp: &Path,
    out: &File,
    write: impl FnOnce() -> Result<()>,
) -> Result<()> {
    let Err(error) = write() else { return Ok(()) };
    let cleanup = || -> io::Result<()> {
        match temp.symlink_metadata() {
            Ok(meta) => {
                let original = out.metadata()?;
                if (meta.dev(), meta.ino()) != (original.dev(), original.ino()) {
                    return Err(io::Error::other("临时文件已被替换"));
                }
                fs::remove_file(temp)?;
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e),
        }
        fs::remove_dir(folder)
    };
    match cleanup() {
        Ok(()) => Err(error),
        Err(e) => Err(format!(
            "{error}。临时镜像清理失败（{e}），请检查：{}",
            folder.display()
        )
        .into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_copy_removes_only_its_own_temporary_file() -> Result<()> {
        for replaced in [false, true] {
            let folder = private_dir(&env::temp_dir(), "jiyi-image")?;
            let temp = folder.join("disk.img.partial");
            let out = File::create_new(&temp)?;
            let err = ordinary_image(&folder, &temp, &out, || {
                out.write_all_at(b"partial", 0)?;
                if replaced {
                    fs::remove_file(&temp)?;
                    fs::write(&temp, b"another file")?;
                }
                Err("读取失败".into())
            })
            .unwrap_err();
            assert!(err.to_string().contains("读取失败"));
            if replaced {
                assert!(err.to_string().contains(&*folder.to_string_lossy()));
                assert_eq!(fs::read(&temp)?, b"another file");
                fs::remove_dir_all(folder)?;
            } else {
                assert!(!folder.exists());
            }
        }
        Ok(())
    }

    #[test]
    fn direct_open_requires_full_declared_rescue_length() -> Result<()> {
        let folder = private_dir(&env::temp_dir(), "jiyi-map")?;
        let partial = folder.join("rescue.img.partial");
        let map = folder.join("rescue.map.json");
        let out = File::create_new(&partial)?;
        let m = Map {
            schema: RESCUE_SCHEMA.into(),
            format: RESCUE_FORMAT,
            size: 8192,
            source: hex([]),
            offset: 4096,
            gaps: vec![],
            modified: None,
            sha256: hex([0u8; 4096]),
        };
        m.checkpoint(&out, &map)?;
        assert_eq!(load(&map)?.offset, 4096);
        let error = Source::open(&partial, false, Access::CommandLine)
            .err()
            .unwrap();
        assert!(error.to_string().contains("续作记录长度"), "{error}");
        let mut invalid = read_json(&map, 2 * MIB)?;
        invalid.as_object_mut().unwrap().remove("schema");
        fs::write(&map, invalid.to_string())?;
        assert!(load(&map).is_err());
        invalid["schema"] = json!(RESCUE_SCHEMA);
        invalid["format"] = json!(2);
        fs::write(&map, invalid.to_string())?;
        assert!(load(&map).is_err());
        fs::remove_dir_all(folder)?;
        Ok(())
    }
}
