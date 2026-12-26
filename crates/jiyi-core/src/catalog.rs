//! Bounded two-pass directory map shared by Unix filesystem readers. Ranges
//! are volume-relative byte spans in file order; no sparse holes are invented.
use super::*;
pub type Runs = Vec<(usize, usize)>;
pub fn push(runs: &mut Runs, p: usize, n: usize) -> Option<()> {
    if n == 0 || p.checked_add(n).is_none() {
        return None;
    }
    if let Some(last) = runs.last_mut() {
        if last.0 + last.1 == p {
            last.1 += n;
            return Some(());
        }
    }
    if runs.len() >= 16384 {
        return None;
    }
    runs.push((p, n));
    Some(())
}
pub struct Catalog<'a> {
    pub src: &'a Source,
    root: u64,
    fs: &'static str,
    action: &'a str,
    targets: &'a HashMap<usize, usize>,
    links: HashMap<u64, (u64, Vec<u8>, bool)>,
    cost: usize,
    count: usize,
    #[cfg(test)]
    pub(crate) rows: Vec<serde_json::Value>,
}
impl<'a> Catalog<'a> {
    pub fn new(
        src: &'a Source,
        root: u64,
        fs: &'static str,
        action: &'a str,
        targets: &'a HashMap<usize, usize>,
    ) -> Self {
        Self {
            src,
            root,
            fs,
            action,
            targets,
            links: HashMap::new(),
            cost: 0,
            count: 0,
            #[cfg(test)]
            rows: Vec::new(),
        }
    }
    pub fn link(&mut self, id: u64, parent: u64, raw: &[u8], current: bool) -> Result<()> {
        self.src.budget.probes(1)?;
        if id == 0
            || id == parent
            || id == self.root
            || raw.is_empty()
            || raw.len() > 255
            || raw == b"."
            || raw == b".."
            || raw.iter().any(|&c| c < 32 || c == b'/' || c == b'\\')
        {
            return Ok(());
        }
        if self.links.get(&id).is_some_and(|x| x.2 || !current) {
            return Ok(());
        }
        self.cost += 128 + raw.len() * 3;
        if self.cost > 96 * MIB {
            return Err("目录索引超出预算，请缩小范围".into());
        }
        self.links.insert(id, (parent, raw.to_vec(), current));
        Ok(())
    }
    /// Residual forks may corroborate a deep candidate, never infer a size.
    pub fn matched_length(&self, at: usize) -> Option<usize> {
        self.targets.get(&at).copied()
    }
    #[cfg(test)]
    pub(crate) fn link_of(&self, id: u64) -> Option<(u64, String, bool)> {
        self.links.get(&id).map(|(parent, raw, live)| {
            (
                *parent,
                formats::display_path(raw, Default::default()),
                *live,
            )
        })
    }
    pub fn emit(&mut self, id: u64, time: u64, current: bool, runs: Runs, why: &str) -> Result<()> {
        self.encoded(id, time, current, runs, why, &[])
    }
    pub fn encoded(
        &mut self,
        id: u64,
        time: u64,
        current: bool,
        runs: Runs,
        why: &str,
        parts: &[codec::Part],
    ) -> Result<()> {
        let Some(&(at, n)) = runs.first() else {
            return Ok(());
        };
        let only = !matches!(self.action, "quick" | "quick-encoded");
        if parts.iter().any(|p| p.0 != 0) && self.action != "quick-encoded" {
            return Ok(());
        }
        if only
            && (runs.len() != 1
                || self.targets.get(&at) != Some(&n)
                || self.action == "link-free" && current)
        {
            return Ok(());
        }
        let mut ordered = runs.clone();
        ordered.sort_unstable();
        let mut end = 0;
        for (p, n) in ordered {
            if p < end || n == 0 || n > self.src.size.saturating_sub(p) {
                return Ok(());
            }
            end = p + n
        }
        let mut names = vec![];
        let mut parent = id;
        let mut len = 0;
        let mut seen = Vec::new();
        while parent != self.root && names.len() < 64 && !seen.contains(&parent) {
            let Some((up, name, live)) = self.links.get(&parent) else {
                break;
            };
            if current && !*live || len + name.len() > 3800 {
                break;
            }
            len += name.len() + 1;
            names.push(name.as_slice());
            seen.push(parent);
            parent = *up
        }
        names.reverse();
        let raw = names.join(&b'/');
        let (name, state) = if names.is_empty() {
            (format!("inode_{id}.bin"), "unknown")
        } else {
            (
                formats::display_path(&raw, Default::default()),
                if parent == self.root {
                    "full"
                } else {
                    "partial"
                },
            )
        };
        self.count += 1;
        if self.count > MAX_HITS {
            return Err("candidates".into());
        }
        let origin = if current {
            "当前记录"
        } else {
            "历史记录，数据块可能已重用"
        };
        let mut row = json!({
            "name":name, "ranges":runs, "time":time.min(u32::MAX as u64),
            "path_state":state, "current":current, "match_only":only,
            "grade":if current && state=="full" {"B"} else {"C"},
            "why":format!("{} · {origin} · {why}", self.fs)
        });
        if !raw.is_empty() && raw != name.as_bytes() {
            row["raw_names"] = json!({(name): formats::raw_hex(&raw)});
        }
        if !parts.is_empty() && self.action == "quick-encoded" {
            row["encoded"] = json!(parts)
        }
        #[cfg(test)]
        self.rows.push(row.clone());
        self.src.emit(row)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::disk::Disk;

    fn temp_source(name: &str, data: &[u8]) -> (std::path::PathBuf, Source) {
        let path = std::env::temp_dir().join(format!("jiyi-cat-{}-{name}", std::process::id()));
        std::fs::write(&path, data).unwrap();
        let file = File::open(&path).unwrap();
        let src = Source::new(Disk::Raw(file), 0, data.len());
        (path, src)
    }

    #[test]
    fn push_merges_and_bounds_runs() {
        let mut runs = Vec::new();
        assert!(push(&mut runs, 0, 0).is_none());
        assert!(push(&mut runs, usize::MAX, 1).is_none());
        assert_eq!(push(&mut runs, 10, 5), Some(()));
        assert_eq!(push(&mut runs, 15, 5), Some(()));
        assert_eq!(runs, vec![(10, 10)]);
        assert_eq!(push(&mut runs, 100, 2), Some(()));
        assert_eq!(runs, vec![(10, 10), (100, 2)]);
        let mut big = Vec::new();
        for i in 0..16384usize {
            assert_eq!(push(&mut big, i * 10, 5), Some(()));
        }
        assert!(push(&mut big, 1_000_000, 1).is_none());
        assert_eq!(big.len(), 16384);
    }

    #[test]
    fn links_prefer_current_and_reject_invalid_names() {
        let (path, src) = temp_source("links", &[0u8; 16]);
        let targets = HashMap::new();
        let mut cat = Catalog::new(&src, 3, "F2FS", "quick", &targets);
        cat.link(3, 0, b"root", true).unwrap();
        cat.link(5, 5, b"self", true).unwrap();
        cat.link(6, 3, b"bad/name", true).unwrap();
        cat.link(7, 3, b".", true).unwrap();
        cat.link(7, 3, b"..", true).unwrap();
        cat.link(7, 3, b"", true).unwrap();
        cat.link(7, 3, &[b'x'; 256], true).unwrap();
        for id in [3, 5, 6, 7] {
            assert!(cat.link_of(id).is_none(), "{id}");
        }
        cat.link(8, 3, b"old", false).unwrap();
        assert_eq!(cat.link_of(8).unwrap().1, "old");
        // 旧记录不能覆盖新名称，新记录优先。
        cat.link(8, 4, b"new", true).unwrap();
        assert_eq!(cat.link_of(8).unwrap().1, "new");
        assert!(cat.link_of(8).unwrap().2);
        cat.link(8, 9, b"stale", false).unwrap();
        assert_eq!(cat.link_of(8).unwrap().1, "new");
        // 已有当前目录项后不再接受后续同名链接。
        cat.link(8, 10, b"newer", true).unwrap();
        assert_eq!(cat.link_of(8).unwrap().1, "new");
        assert_eq!(cat.link_of(8).unwrap().0, 4);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn encoded_rows_follow_action_and_target_rules() {
        let (path, src) = temp_source("rows", &[0u8; 4096]);
        let targets = HashMap::new();
        // 普通 quick 不导出编码区段。
        let mut cat = Catalog::new(&src, 256, "Btrfs", "quick", &targets);
        cat.link(257, 256, b"b", true).unwrap();
        cat.link(100, 257, b"a.txt", true).unwrap();
        cat.encoded(
            100,
            123,
            true,
            vec![(100, 50)],
            "why",
            &[codec::Part(1, 50, 0, 50, 4096, None)],
        )
        .unwrap();
        assert!(cat.rows.is_empty());
        // quick-encoded 导出 encoded 与完整路径。
        let mut cat = Catalog::new(&src, 256, "Btrfs", "quick-encoded", &targets);
        cat.link(257, 256, b"b", true).unwrap();
        cat.link(100, 257, b"a.txt", true).unwrap();
        cat.encoded(
            100,
            123,
            true,
            vec![(100, 50)],
            "why",
            &[codec::Part(1, 50, 0, 50, 4096, None)],
        )
        .unwrap();
        assert_eq!(cat.rows.len(), 1);
        let row = &cat.rows[0];
        assert_eq!(row["name"], "b/a.txt");
        assert_eq!(row["path_state"], "full");
        assert_eq!(row["grade"], "B");
        assert_eq!(row["encoded"][0][0], 1);
        // 非编码动作只接受目标范围且要求单区段。
        let mut targets = HashMap::new();
        targets.insert(100usize, 50usize);
        let mut cat = Catalog::new(&src, 256, "XFS", "link", &targets);
        cat.encoded(100, 1, false, vec![(100, 50)], "why", &[])
            .unwrap();
        assert_eq!(cat.rows.len(), 1);
        assert_eq!(cat.rows[0]["match_only"], true);
        let mut cat = Catalog::new(&src, 256, "XFS", "link", &targets);
        cat.encoded(100, 1, false, vec![(100, 49)], "why", &[])
            .unwrap();
        assert!(cat.rows.is_empty());
        let mut cat = Catalog::new(&src, 256, "XFS", "quick", &targets);
        cat.encoded(101, 1, false, vec![(101, 50)], "why", &[])
            .unwrap();
        assert_eq!(cat.rows.len(), 1);
        assert_eq!(cat.rows[0]["name"], "inode_101.bin");
        assert_eq!(cat.rows[0]["path_state"], "unknown");
        // 重叠或超出来源的范围被忽略。
        let mut cat = Catalog::new(&src, 256, "XFS", "quick", &targets);
        cat.encoded(102, 1, false, vec![(4000, 200)], "why", &[])
            .unwrap();
        cat.encoded(103, 1, false, vec![(10, 20), (20, 20)], "why", &[])
            .unwrap();
        assert!(cat.rows.is_empty());
        let _ = std::fs::remove_file(path);
    }
}
