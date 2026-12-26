//! Stream through results only. Candidate names are never treated as paths.
use super::*;
use serde::de::{DeserializeSeed, Deserializer, Error, IgnoredAny, MapAccess, SeqAccess, Visitor};
use sm3::Sm3;

#[derive(Deserialize, Default)]
pub struct Entry {
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub sha256: String,
    #[serde(default)]
    pub sm3: String,
}
#[derive(Deserialize)]
struct Row {
    #[serde(default)]
    name: String,
    #[serde(default)]
    path: String,
    #[serde(default)]
    sha256: String,
    #[serde(default)]
    sm3: String,
    #[serde(default)]
    streams: Vec<Entry>,
    error: Option<String>,
    conflict_group: Option<usize>,
}
#[derive(Default, Copy, Clone, PartialEq, Eq)]
pub struct Plan {
    pub total: usize,
    pub conflicts: usize,
    pub streams: usize,
    pub failed: usize,
    pub interrupted: bool,
    identity: (u64, u64, u64, i64, i64),
}
struct Manifest<'a>(&'a mut dyn FnMut(Entry) -> Result<()>);
impl<'de> DeserializeSeed<'de> for Manifest<'_> {
    type Value = Plan;
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> std::result::Result<Plan, D::Error> {
        d.deserialize_seq(self)
    }
}
impl<'de> Visitor<'de> for Manifest<'_> {
    type Value = Plan;
    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("完整的恢复清单")
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> std::result::Result<Plan, A::Error> {
        let mut keys = HashSet::new();
        let mut schema = None;
        let mut format = None;
        let mut results = None;
        let mut interrupted = false;
        while let Some(key) = map.next_key::<String>()? {
            if keys.len() >= 256 || !keys.insert(key.clone()) {
                return Err(A::Error::custom("清单键重复或过多"));
            }
            match key.as_str() {
                "schema" => schema = Some(map.next_value::<String>()?),
                "manifest_format" => format = Some(map.next_value::<u8>()?),
                "results" => results = Some(map.next_value_seed(Manifest(self.0))?),
                "export_cancelled" => interrupted = map.next_value()?,
                _ => {
                    map.next_value::<IgnoredAny>()?;
                }
            }
        }
        if schema.as_deref() != Some(MANIFEST_SCHEMA) || format != Some(MANIFEST_FORMAT) {
            return Err(A::Error::custom("请选择辑佚数据恢复生成的 v1 恢复清单"));
        }
        let mut plan = results.ok_or_else(|| A::Error::custom("缺少恢复结果"))?;
        plan.interrupted = interrupted;
        Ok(plan)
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> std::result::Result<Plan, A::Error> {
        let mut plan = Plan::default();
        while let Some(row) = seq.next_element::<Row>()? {
            plan.total += 1 + row.streams.len();
            if row.streams.len() > 16 || plan.total > 8_000_000 {
                return Err(A::Error::custom("清单记录数量超限"));
            }
            if row.error.is_some() {
                if !row.streams.is_empty() || row.name.is_empty() || row.name.len() > 16384 {
                    return Err(A::Error::custom("恢复失败记录无效"));
                }
                plan.failed += 1;
                (self.0)(Entry {
                    path: row.name,
                    ..Entry::default()
                })
                .map_err(A::Error::custom)?;
                continue;
            }
            plan.conflicts += usize::from(row.conflict_group.is_some());
            plan.streams += row.streams.len();
            let file = Entry {
                path: row.path,
                sha256: row.sha256,
                sm3: row.sm3,
            };
            for (i, entry) in std::iter::once(file).chain(row.streams).enumerate() {
                if !entry
                    .path
                    .starts_with(if i == 0 { "files/" } else { "salvage/" })
                    || relative_parts(&entry.path).is_err()
                    || !valid_hash(&entry.sha256)
                    || !valid_hash(&entry.sm3)
                {
                    return Err(A::Error::custom("清单文件名或摘要无效"));
                }
                (self.0)(entry).map_err(A::Error::custom)?;
            }
        }
        Ok(plan)
    }
}

// Check cancellation even while skipping a long list of non-exported candidates.
struct Input(File);
impl Read for Input {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        if stopped() {
            return Err(io::Error::other(TaskStopped));
        }
        self.0.read(bytes)
    }
}
fn walk(path: &Path, mut visit: impl FnMut(Entry) -> Result<()>) -> Result<Plan> {
    let f = regular(path)?;
    let before = stamp(&f.metadata()?);
    if before.2 > 8192 * MIB {
        return Err("清单超过 8 GiB".into());
    }
    let mut buf = BufReader::new(Input(f));
    if buf.fill_buf()?.starts_with(&[239, 187, 191]) {
        buf.consume(3)
    }
    let mut d = serde_json::Deserializer::from_reader(buf);
    // Serde's custom errors discard the cause. Keep the original visitor error
    // so callers can distinguish cancellation from invalid JSON or I/O failure.
    let mut failure = None;
    let parsed = (&mut d).deserialize_map(Manifest(&mut |entry| {
        if let Err(error) = running().and_then(|_| visit(entry)) {
            failure = Some(error);
            return Err("清单处理未完成".into());
        }
        Ok(())
    }));
    if let Some(error) = failure {
        return Err(error);
    }
    let mut plan = match parsed.and_then(|plan| d.end().map(|_| plan)) {
        Ok(plan) => plan,
        Err(error) if error.is_io() => return Err(io::Error::from(error).into()),
        Err(error) => return Err(error.into()),
    };
    plan.identity = stamp(&regular(path)?.metadata()?);
    if plan.identity != before {
        return Err("清单已更改，请重新选择".into());
    }
    Ok(plan)
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub enum State {
    Passed,
    Changed,
    Missing,
    Unreadable,
    Failed,
}
pub struct Checked {
    pub expected: Entry,
    pub state: State,
    pub size: Option<u64>,
    pub sha256: String,
    pub sm3: String,
}
impl Checked {
    fn read(&mut self, root: &Path, buffer: &mut [u8]) -> Result<()> {
        let file = under(root, &self.expected.path)?;
        let before = stamp(&file.metadata()?);
        self.size = Some(before.2);
        let mut sha = Sha256::new();
        let mut sm = Sm3::new();
        let mut reader = file.take(before.2);
        while reader.limit() > 0 {
            running()?;
            let n = reader.read(buffer)?;
            if n == 0 {
                return Err("副本读取不完整".into());
            }
            sha.update(&buffer[..n]);
            sm.update(&buffer[..n]);
        }
        if stamp(&reader.get_ref().metadata()?) != before
            || stamp(&under(root, &self.expected.path)?.metadata()?) != before
        {
            return Err("校验期间文件已改变".into());
        }
        self.sha256 = format!("{:x}", sha.finalize());
        self.sm3 = format!("{:x}", sm.finalize());
        self.state = if self.sha256 == self.expected.sha256 && self.sm3 == self.expected.sm3 {
            State::Passed
        } else {
            State::Changed
        };
        Ok(())
    }
}

fn check_files(
    path: &Path,
    plan: Plan,
    mut visit: impl FnMut(Checked) -> Result<()>,
) -> Result<Plan> {
    if stamp(&regular(path)?.metadata()?) != plan.identity {
        return Err("清单已更改，请重新选择".into());
    }
    let root = path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut buffer = vec![0; MIB as usize];
    walk(path, |expected| {
        let mut item = Checked {
            expected,
            size: None,
            state: State::Failed,
            sha256: String::new(),
            sm3: String::new(),
        };
        // A failed export has a display name only. Never use that name to open a file.
        if !item.expected.sha256.is_empty() {
            if let Err(e) = item.read(root, &mut buffer) {
                running()?;
                item.state = if e
                    .downcast_ref::<io::Error>()
                    .is_some_and(|e| e.kind() == io::ErrorKind::NotFound)
                {
                    State::Missing
                } else {
                    State::Unreadable
                };
            }
        }
        visit(item)
    })
}

pub fn verify(path: &Path) -> Result<usize> {
    Ok(verify_plan(path)?.total)
}
pub(crate) fn verify_plan(path: &Path) -> Result<Plan> {
    // Validate the entire manifest before opening any of its paths, even when
    // the JSON object stores its format fields after the result array.
    let plan = inspect(path)?;
    let checked = check_files(path, plan, |item| {
        let reason = match item.state {
            State::Passed => return Ok(()),
            State::Changed => "副本校验不一致",
            State::Missing => "副本缺失",
            State::Unreadable => "副本无法读取或在校验期间发生变化",
            State::Failed => "原恢复任务未能写出文件",
        };
        Err(format!("{reason} {}", clean(&item.expected.path)).into())
    })?;
    if checked != plan {
        return Err("清单已更改，请重新选择".into());
    }
    Ok(plan)
}

pub fn inspect(path: &Path) -> Result<Plan> {
    let plan = walk(path, |_| Ok(()))?;
    if plan.total == 0 {
        return Err("这份清单没有导出记录，请选择恢复文件时生成的 manifest.json。".into());
    }
    Ok(plan)
}

#[derive(Default)]
pub struct Report {
    pub items: Vec<Checked>,
    pub passed: usize,
    pub changed: usize,
    pub missing: usize,
    pub unreadable: usize,
    pub failed: usize,
    pub stopped: bool,
}

impl Report {
    pub fn total(&self) -> usize {
        self.passed + self.changed + self.missing + self.unreadable + self.failed
    }
    pub fn run(&mut self, path: &Path, plan: Plan) -> Result<()> {
        TOTAL.store(plan.total as u64, Relaxed);
        // Count every record. Reserve separate detail space for problems even on very large restores.
        let limit = (available().unwrap_or(256 * MIB) / 32).clamp(2 * MIB, 24 * MIB);
        let mut space = [limit, limit];
        let result = check_files(path, plan, |item| {
            match item.state {
                State::Passed => self.passed += 1,
                State::Changed => self.changed += 1,
                State::Missing => self.missing += 1,
                State::Unreadable => self.unreadable += 1,
                State::Failed => self.failed += 1,
            }
            let left = &mut space[usize::from(item.state == State::Passed)];
            let cost = 640 + item.expected.path.capacity() as u64;
            if cost <= *left {
                *left -= cost;
                self.items.push(item);
            }
            POSITION.store(self.total() as u64, Relaxed);
            COUNT.store((self.total() - self.passed) as u64, Relaxed);
            Ok(())
        });
        if result.as_ref().is_err_and(|e| is_stopped_error(e.as_ref())) {
            self.stopped = true;
        } else if result? != plan {
            return Err("清单已更改，请重新选择".into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verification_keeps_other_results_after_bad_copies() {
        let dir = private_dir(&env::temp_dir(), "jiyi-check").unwrap();
        let path = dir.join("manifest.json");
        fs::create_dir(dir.join("files")).unwrap();
        fs::write(dir.join("files/intact"), b"hello").unwrap();
        fs::write(dir.join("files/changed"), b"altered").unwrap();
        std::os::unix::fs::symlink("intact", dir.join("files/link")).unwrap();
        let entry = |name: &str| json!({"path":format!("files/{name}"), "sha256":hex(b"hello"), "sm3":format!("{:x}",Sm3::digest(b"hello"))});
        let mut data = json!({
            "schema": MANIFEST_SCHEMA,
            "manifest_format": MANIFEST_FORMAT,
            "results":[entry("changed"),entry("missing"),entry("link"),{"error":"full", "name":"lost"},entry("intact")],
            "export_cancelled":true
        });
        fs::write(&path, data.to_string()).unwrap();
        let plan = inspect(&path).unwrap();
        assert!(plan.interrupted);
        let error = walk(&path, |_| Err(TaskStopped.into())).err().unwrap();
        assert!(is_stopped_error(error.as_ref()));
        let error = walk(&path, |_| Err("任务已停止".into())).err().unwrap();
        assert!(!is_stopped_error(error.as_ref()));
        let mut report = Report::default();
        report.run(&path, plan).unwrap();
        assert_eq!(report.total(), 5);
        assert_eq!(
            (
                report.changed,
                report.missing,
                report.unreadable,
                report.failed,
                report.passed
            ),
            (1, 1, 1, 1, 1)
        );
        assert!(verify(&path).is_err());
        data["results"] = json!([entry("../other")]);
        fs::write(&path, data.to_string()).unwrap();
        assert!(inspect(&path).is_err());
        assert!(Report::default().run(&path, plan).is_err());
        data["results"] = json!([]);
        fs::write(&path, data.to_string()).unwrap();
        assert!(inspect(&path).is_err());
        data["results"] = json!([entry("intact")]);
        data["manifest_format"] = json!(2);
        fs::write(&path, data.to_string()).unwrap();
        assert!(verify(&path).is_err());
        data["manifest_format"] = json!(MANIFEST_FORMAT);
        data.as_object_mut().unwrap().remove("schema");
        fs::write(&path, data.to_string()).unwrap();
        assert!(verify(&path).is_err());
        fs::remove_dir_all(dir).unwrap();
    }
}
