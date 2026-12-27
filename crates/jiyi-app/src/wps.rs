use super::*;
#[derive(Debug, Clone)]
pub struct Backup {
    root: PathBuf,
    path: String,
    identity: (u64, u64, u64, i64, i64),
}
impl Backup {
    pub(crate) fn path_bytes(&self) -> usize {
        self.root.as_os_str().len() + self.path.len()
    }
    pub fn open(&self) -> Result<File> {
        let f = under(&self.root, &self.path)?;
        self.validate(&f)?;
        Ok(f)
    }
    pub fn validate(&self, f: &File) -> Result<()> {
        if stamp(&f.metadata()?) != self.identity {
            return Err("WPS 备份已改变，请重新查找".into());
        }
        Ok(())
    }
}
use formats::backup_name as format;
pub fn normalize(h: &mut Hit, file: &dyn discover::Reader) -> Result<()> {
    let &(offset, len) = h.ranges.first().ok_or("缺少备份数据区间")?;
    let mut data = vec![0; 8192.min(len) as usize];
    file.read_exact_at(&mut data, offset)?;
    let detected = if data.starts_with(b"PK\x03\x04") {
        let mut tail = [0; 8192];
        let end = if len > data.len() as u64 {
            let pos = offset.checked_add(len - 8192).ok_or("备份位置越界")?;
            file.read_exact_at(&mut tail, pos)?;
            &tail[..]
        } else {
            &[]
        };
        formats::backup_zip_hint(&data, end)
    } else if data.starts_with(b"%PDF-") {
        "pdf"
    } else if data.starts_with(&[208, 207, 17, 224, 161, 177, 26, 225]) {
        "ole"
    } else {
        ""
    };
    let path = Path::new(&h.name);
    if let Some(s) = format(
        &path.file_name().unwrap_or_default().to_string_lossy(),
        detected,
    ) {
        let name = path.with_file_name(s).to_string_lossy().into_owned();
        const REASON: &str = " · 根据备份名称和容器推断格式";
        if name != h.name && h.why.len() + REASON.len() <= 8192 {
            let mut alternates = vec![h.name.clone()];
            alternates.extend(h.alternates.iter().take(15).cloned());
            if !Hit::names_fit(&name, &alternates) {
                return Ok(());
            }
            h.name = name;
            h.alternates = alternates;
            h.retain_names();
            h.ext = extension(&h.name);
            h.why += REASON;
        }
    }
    Ok(())
}
// A backup may have a timestamp before the extension. Use this normalized
// label only for grouping, never to locate a file or replace the original.
pub fn group_name(h: &Hit) -> String {
    let name = h.name.rsplit('/').next().unwrap_or(&h.name);
    let stem = name.rsplit_once('.').map_or(name, |p| p.0);
    // WPS 在原文件名后追加文档标识、毫秒时间戳和扩展名。只去掉时间戳，
    // 保留标识以区分不同目录里同名的文档，避免把普通长编号当成日期。
    let mut parts = stem.rsplitn(3, '.');
    if let (Some(stamp), Some(id), Some(original)) = (parts.next(), parts.next(), parts.next()) {
        if !original.is_empty()
            && id.len() == 32
            && id.bytes().all(|b| b.is_ascii_hexdigit())
            && stamp.len() == 17
            && stamp.starts_with("20")
            && stamp.bytes().all(|b| b.is_ascii_digit())
        {
            return format!(
                "{}.{}.{}",
                original.to_lowercase(),
                id.to_ascii_lowercase(),
                h.ext
            );
        }
    }
    let mut key = stem.to_lowercase();
    if let Some((start, _)) = stem.match_indices("20").find(|&(i, _)| {
        if i == 0 || stem.as_bytes()[i - 1].is_ascii_digit() {
            return false;
        }
        let suffix = &stem[i..];
        let digits = suffix.chars().filter(char::is_ascii_digit).count();
        matches!(digits, 12 | 14)
            && suffix
                .chars()
                .all(|c| c.is_ascii_digit() || "T _-.:(（）)[]".contains(c))
    }) {
        let plain = stem[..start].trim_matches(|c| " ~_-.()（）[]".contains(c));
        if !plain.is_empty() {
            key = plain.to_lowercase()
        }
    }
    format!("{key}.{}", h.ext)
}
pub fn inventory(root: &Path) -> Result<Session> {
    let root = root.canonicalize()?;
    let nested = root.join(WPS);
    let root = if nested.is_dir() {
        if nested.canonicalize()? != nested {
            return Err("备份路径含链接，请选择实际备份文件夹".into());
        }
        nested
    } else if root == Path::new("/")
        || root == Path::new("/home")
        || root.parent() == Some(Path::new("/home"))
        || root.join(".local").is_dir()
    {
        return Err("该用户目录下没有找到 WPS 备份，请选择实际备份文件夹".into());
    } else {
        root
    };
    let src = Source::folder(&root)?;
    let mut cmd = engine::command("wps-folders")?;
    engine::pass(&mut cmd, src.file.plain().ok_or("需要备份目录")?);
    let mut p = engine::Process::spawn(cmd.stdout(Stdio::piped()))?;
    let mut sess = Session::new(src);
    sess.mode = "wps".into();
    let mut lines = p.output();
    let mut line = String::new();
    while read_record(&mut lines, &mut line)? {
        running()?;
        let v: Value = serde_json::from_str(&line)?;
        let Some(relative) = v["path"].as_str() else {
            if v["limited"] == true || number(&v, "skipped") > 0 {
                sess.notice = format!(
                    "跳过 {} 项，可能涉及跨挂载点、权限受限、条目变动或目录层级过深。",
                    number(&v, "skipped")
                )
            }
            continue;
        };
        let path = Path::new(relative);
        let Some(name) = format(
            &path.file_name().unwrap_or_default().to_string_lossy(),
            field(&v, "detected"),
        ) else {
            continue;
        };
        let backup = Backup {
            root: sess.src.path.clone(),
            path: relative.into(),
            identity: serde_json::from_value(v["identity"].clone())?,
        };
        let size = backup.identity.2;
        let display = clean(&path.with_file_name(name).to_string_lossy());
        let h = Hit {
            id: 0,
            ext: extension(&display),
            name: display,
            size,
            grade: "A".into(),
            why: format!("WPS 历史备份 · {}", clean(relative)),
            time: (backup.identity.3 / 1_000_000_000).clamp(0, u32::MAX as i64) as u32,
            mode: "wps".into(),
            ranges: vec![(0, size)],
            current: 1,
            path_state: "full".into(),
            backup: Some(backup),
            ..Hit::default()
        };
        sess.index.add_wps(h)?;
    }
    p.finish()?;
    sess.index.rows.sort_by_key(|h| std::cmp::Reverse(h.time));
    for (i, h) in sess.index.rows.iter_mut().enumerate() {
        h.id = i + 1
    }
    Ok(sess)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backup_accounting_and_inferred_names_preserve_index_limits() {
        let mut h = Hit {
            name: format!("{}/a", "a".repeat(4094)),
            ranges: vec![(0, 5)],
            current: 1,
            ..Hit::default()
        };
        let root = private_dir(&env::temp_dir(), "jiyi-backup-normalize").unwrap();
        let p = root.join("copy");
        fs::write(&p, b"%PDF-").unwrap();
        let file = File::open(&p).unwrap();
        let old = h.name.clone();
        normalize(&mut h, &file).unwrap();
        assert_eq!(h.name, old);
        h.name = "backup".into();
        h.why = "a".repeat(8192);
        normalize(&mut h, &file).unwrap();
        assert_eq!(h.name, "backup");
        h.why.clear();
        normalize(&mut h, &file).unwrap();
        assert_eq!(h.ext, "pdf");
        h.backup = Some(Backup {
            root: root.clone(),
            path: "copy".into(),
            identity: stamp(&file.metadata().unwrap()),
        });
        let mut idx = Index::default();
        let cost = h.cost();
        idx.add_wps(h).unwrap();
        assert_eq!(
            (idx.used, idx.present_count, idx.item(1).unwrap().id),
            (cost, 1, 1)
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn group_name_strips_millisecond_wps_timestamps() {
        let make = |name: &str| Hit {
            name: name.into(),
            ext: "wps".into(),
            mode: "wps".into(),
            ..Hit::default()
        };
        let a = make("文字文稿.wps.B37A216102D956767A34F7022A9E8073.20261222172618533.wps");
        let b = make("文字文稿.wps.B37A216102D956767A34F7022A9E8073.20261222152524533.wps");
        assert_eq!(group_name(&a), group_name(&b));
        let other = make("文字文稿.wps.B37A216102D956767A34F7022A9E8074.20261222152524533.wps");
        assert_ne!(group_name(&a), group_name(&other));
        assert_ne!(
            group_name(&make("编号.20261222172618533.wps")),
            group_name(&make("编号.20261222152524533.wps"))
        );
        assert_eq!(
            group_name(&a),
            "文字文稿.wps.b37a216102d956767a34f7022a9e8073.wps"
        );
    }
}
