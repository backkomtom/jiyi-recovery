use super::*;
use engine::{command, send, Input, Process};
const MAX_NAME_BYTES: usize = 64 * 1024;
const MAX_CANDIDATE_COST: u64 = 1536 * 1024;
pub(crate) const MAX_ENGINE_LINE: usize = 16 * MIB as usize;

pub(crate) fn read_record(reader: &mut impl BufRead, line: &mut String) -> Result<bool> {
    line.clear();
    let n = reader
        .by_ref()
        .take(MAX_ENGINE_LINE as u64 + 1)
        .read_line(line)?;
    if n > MAX_ENGINE_LINE {
        return Err("引擎记录超长".into());
    }
    if n > 0 && !line.ends_with('\n') {
        return Err("引擎记录不完整".into());
    }
    Ok(n != 0)
}

pub const MODES: [&str; 3] = ["quick", "free", "deep"];
pub const WPS: &str = ".local/share/Kingsoft/office6/data/backup/";
pub fn modes() -> Value {
    json!({"quick":"快速扫描","free":"深度扫描 · 空闲块","deep":"深度扫描 · 全部区域","wps":"WPS 历史备份"})
}
pub fn checks() -> Value {
    json!({"ok":"结构通过","review":"需复核","limited":"有限检查","locked":"已加密","unchecked":"未支持"})
}
pub fn clean(s: &str) -> String {
    s.chars().map(clean_char).collect()
}
pub(crate) fn clean_char(c: char) -> char {
    if c.is_control()
        || matches!(c,'\u{061c}'|'\u{200e}'|'\u{200f}'|'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
    {
        '_'
    } else {
        c
    }
}
fn valid_path(path: &str) -> bool {
    let first = path
        .split(['/', '\\'])
        .next()
        .unwrap_or_default()
        .as_bytes();
    !(first.len() == 2 && first[0].is_ascii_alphabetic() && first[1] == b':')
        && !path
            .split(['/', '\\'])
            .any(|part| matches!(part, ".." | "." | ""))
}
pub fn extension(s: &str) -> String {
    Path::new(s)
        .extension()
        .unwrap_or_default()
        .to_string_lossy()
        .to_lowercase()
        .chars()
        .take(16)
        .collect()
}
fn family(ext: &str) -> &str {
    match ext {
        "jpeg" => "jpg",
        "tif" => "tiff",
        "aif" => "aiff",
        "midi" => "mid",
        "wps" | "wpt" => "doc",
        "et" | "ett" => "xls",
        "dps" | "dpt" => "ppt",
        _ => ext,
    }
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Hit {
    #[serde(default)]
    pub id: usize,
    pub name: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub raw_names: BTreeMap<String, String>,
    #[serde(skip_deserializing, skip_serializing_if = "Option::is_none")]
    pub conflict_group: Option<usize>,
    #[serde(skip_deserializing, skip_serializing_if = "Option::is_none")]
    pub overlap_with: Option<usize>,
    #[serde(default)]
    pub ext: String,
    #[serde(default)]
    pub size: u64,
    pub grade: String,
    pub why: String,
    pub time: u32,
    #[serde(default)]
    pub mode: String,
    pub ranges: Vec<(u64, u64)>,
    /// Candidate-relative offsets, not device addresses.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub uncertain: Vec<(u64, u64)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scan_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub encoded: Vec<codec::Part>,
    #[serde(default)]
    pub selected: u8,
    pub sample: Option<String>,
    #[serde(default)]
    pub path_state: String,
    #[serde(default)]
    pub alternates: Vec<String>,
    #[serde(default)]
    pub current: u8,
    #[serde(default)]
    pub chosen: u8,
    #[serde(skip_deserializing)]
    pub assessment: String,
    #[serde(skip_deserializing)]
    pub assessment_detail: String,
    #[serde(skip)]
    pub backup: Option<wps::Backup>,
}
fn raw_path(hex: &str) -> Result<Vec<u8>> {
    if hex.is_empty()
        || hex.len() > 2 * 16384
        || !hex.len().is_multiple_of(2)
        || !hex.as_bytes().iter().all(u8::is_ascii_hexdigit)
    {
        return Err("原始文件名长度或编码无效".into());
    }
    let raw = (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16))
        .collect::<std::result::Result<Vec<_>, _>>()?;
    if raw.contains(&0)
        || raw
            .split(|&b| b == b'/')
            .any(|s| matches!(s, b"" | b"." | b".."))
    {
        return Err("原始文件名含无效路径".into());
    }
    Ok(raw)
}
impl Hit {
    pub(crate) fn export_name(&self, encoding: formats::NameEncoding) -> Result<String> {
        match self.raw_names.get(&self.name) {
            Some(hex) => Ok(formats::display_path(&raw_path(hex)?, encoding)),
            None => Ok(self.name.clone()),
        }
    }
    pub(crate) fn retain_names(&mut self) {
        self.raw_names
            .retain(|name, _| *name == self.name || self.alternates.contains(name));
    }
    pub(crate) fn lookup_target(&self, v: Volume) -> Option<(u64, u64)> {
        let &[(p, n)] = self.ranges.as_slice() else {
            return None;
        };
        if self.encoded.is_empty()
            && p >= v.base
            && p.checked_add(n)? <= v.base.checked_add(v.len)?
        {
            Some((p - v.base, n))
        } else {
            None
        }
    }
    pub fn cost(&self) -> u64 {
        // Include scratch storage for the interval sweep and conflict text.
        (768 + self
            .raw_names
            .iter()
            .map(|(k, v)| 96 + k.len() + v.len())
            .sum::<usize>()
            + self.encoded.len() * std::mem::size_of::<codec::Part>()
            + self.encoded.iter().filter(|p| p.5.is_some()).count() * 24
            + self.ranges.len() * 72
            + self.uncertain.len() * 16
            + self.scan_sha256.as_ref().map_or(0, String::len)
            + self.why.len()
            + self.name.len()
            + self.alternates.iter().map(|s| s.len() + 32).sum::<usize>()
            + self.backup.as_ref().map_or(0, wps::Backup::path_bytes)
            + self.assessment_detail.len()) as u64
    }
    pub(crate) fn names_fit(name: &str, alternates: &[String]) -> bool {
        name.chars().count() <= 4096
            && name.len() + alternates.iter().map(String::len).sum::<usize>() <= MAX_NAME_BYTES
    }
    pub fn choose(&mut self, n: usize) -> Result<()> {
        let other = self.alternates.get_mut(n).ok_or("没有该历史名称")?;
        std::mem::swap(&mut self.name, other);
        self.ext = extension(&self.name);
        self.chosen = 1;
        self.assessment.clear();
        self.assessment_detail.clear();
        Ok(())
    }
    pub fn valid(&mut self, src: &Source, import: bool) -> Result<bool> {
        if !valid_path(&self.name) || self.alternates.iter().any(|s| !valid_path(s)) {
            return Err("会话包含绝对路径、路径穿越或无效相对路径".into());
        }
        self.why = clean(&self.why);
        if self.ranges.is_empty()
            || self.ranges.len() > 16385
            || self.uncertain.len() > 4096
            || self.scan_sha256.as_ref().is_some_and(|s| !valid_hash(s))
            || self.encoded.len() > 16384
            || self.name.is_empty()
            || self.name.contains('\0')
            || !Self::names_fit(&self.name, &self.alternates)
            || self.why.len() > 8192
            || self.selected > 1
            || self.chosen > 1
            || self.current > 1
            || !matches!(self.grade.as_str(), "A" | "B" | "C" | "D")
            || !MODES.contains(&self.mode.as_str())
            || self.alternates.len() > 16
            || self
                .alternates
                .iter()
                .any(|n| n.is_empty() || n.contains('\0') || n.chars().count() > 4096)
            || self.sample.as_ref().is_some_and(|s| !valid_hash(s))
            || self.cost() > MAX_CANDIDATE_COST
        {
            return Err("候选记录无效".into());
        }
        if self.raw_names.len() > 17 {
            return Err("原始文件名数量超限".into());
        }
        for (name, hex) in &self.raw_names {
            if name != &self.name && !self.alternates.contains(name)
                || clean(&formats::display_path(&raw_path(hex)?, Default::default())) != clean(name)
            {
                return Err("原始文件名与显示路径不符".into());
            }
        }
        if !self.raw_names.is_empty() {
            self.raw_names = std::mem::take(&mut self.raw_names)
                .into_iter()
                .map(|(k, v)| (clean(&k), v))
                .collect();
        }
        let mut ordered = codec::physical(&self.ranges, &self.encoded);
        ordered.sort_unstable();
        let mut end = 0;
        let mut size = 0;
        for (a, n) in ordered {
            if a < end || n == 0 || a > src.size || n > src.size - a {
                return Err("候选数据越界或重叠".into());
            }
            end = a + n;
            size += n;
            if let Some(map) = &src.partial {
                let i = map.gaps.partition_point(|r| r.0 < end);
                if i != 0 {
                    let (p, len) = map.gaps[i - 1];
                    if p + len > a {
                        if import {
                            return Err("候选与缺失区间重叠".into());
                        }
                        return Ok(false);
                    }
                }
            }
        }
        if !self.encoded.is_empty() {
            size = codec::size(&self.ranges, &self.encoded)?;
            if self.mode != "quick" || size > src.size {
                return Err("压缩区段来源无效".into());
            }
        }
        if import && self.size != 0 && size != self.size {
            return Err("候选大小不符".into());
        }
        let mut previous = 0;
        for &(at, len) in &self.uncertain {
            if at < previous || len == 0 || len > size.saturating_sub(at) || self.grade != "D" {
                return Err("待核对区间或等级无效".into());
            }
            previous = at + len;
        }
        self.size = size;
        self.name = clean(&self.name);
        self.ext = extension(&self.name);
        for name in &mut self.alternates {
            *name = clean(name)
        }
        if self.path_state.is_empty() {
            self.path_state = if self.mode == "quick" && !self.name.starts_with("inode_") {
                "full"
            } else {
                "unknown"
            }
            .into()
        }
        if !matches!(self.path_state.as_str(), "full" | "partial" | "unknown") {
            return Err("原路径状态无效".into());
        }
        Ok(true)
    }
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct RebuildVideo {
    pub ranges: [(u64, u64); 1],
    pub frames: u64,
    pub width: u32,
    pub height: u32,
}
impl RebuildVideo {
    pub(crate) fn valid(self, size: u64) -> bool {
        let [(start, len)] = self.ranges;
        len > 0
            && len <= size.saturating_sub(start)
            && (3..=1_000_000).contains(&self.frames)
            && (self.width == 0 && self.height == 0
                || (16..=16384).contains(&self.width) && (16..=16384).contains(&self.height))
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Point {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub directories_done: bool,
    #[serde(default, skip_serializing_if = "formats::Scope::is_default")]
    pub scope: formats::Scope,
    pub position: u64,
    pub complete: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub limit_reached: String,
    #[serde(default)]
    pub restricted: u64,
    #[serde(default)]
    pub sparse_skipped: u64,
    #[serde(default)]
    pub regions: Vec<(u64, u64)>,
    #[serde(default)]
    pub reviewed: usize,
    #[serde(default)]
    pub review_limited: u64,
    #[serde(default)]
    pub regions_truncated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub review_cursor: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub batch_start: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fragment_position: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fragment_limited: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub video_missing: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub video_uncertain: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub video_conflicting: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub video_incomplete: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub video_issues: Vec<(u64, jiyi_core::VideoIssue)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fragment_grid: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unreadable_blocks: Option<u64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub video_coverage: BTreeMap<u64, (u64, u64)>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rebuilds: Vec<RebuildVideo>,
}
impl Point {
    fn validate(&self, size: u64, mode: &str) -> Result<()> {
        self.scope.validate(size)?;
        let bound = self.scope.end.unwrap_or(size);
        if !MODES.contains(&mode)
            || mode != "deep" && (self.directories_done || self.scope.needs_directory())
            || mode == "quick" && !self.scope.is_default()
            || self.position > bound
            || self.position < self.scope.start
            || self.complete && self.position != bound
            || self
                .batch_start
                .is_some_and(|p| p < self.scope.start || p > self.position)
            || !self.limit_reached.is_empty()
                && (self.complete
                    || !matches!(
                        self.limit_reached.as_str(),
                        "batch"
                            | "engine"
                            | "memory"
                            | "index"
                            | "probes"
                            | "reads"
                            | "candidates"
                            | "backups"
                    ))
            || self.regions.len() > 8192
            || self.regions.windows(2).any(|w| w[0].1 > w[1].0)
            || self.reviewed > self.regions.len()
            || !self.regions.is_empty() && (mode == "quick" || self.restricted == 0)
            || self
                .regions
                .iter()
                .any(|&(a, b)| a >= b || a < self.scope.start || b > bound || b - a > MIB)
            || self.review_cursor.is_some_and(|c| {
                self.regions
                    .get(self.reviewed)
                    .is_none_or(|&(a, b)| c <= a || c >= b)
            })
            || self
                .fragment_position
                .is_some_and(|p| mode != "deep" || p == 0 || p >= size || p % 4096 != 0)
            || self
                .fragment_grid
                .is_some_and(|g| mode != "deep" || g >= 4096 || g >= size || !g.is_multiple_of(512))
            || self
                .unreadable_blocks
                .is_some_and(|n| mode != "deep" || n > size.div_ceil(4096))
            || self.rebuilds.len() > 128
            || self
                .rebuilds
                .iter()
                .any(|r| mode != "deep" || !r.valid(size))
            || self.video_coverage.len() > 128
            || self.video_coverage.iter().any(|(pos, &(found, total))| {
                total == 0
                    || found > total
                    || total > size
                    || !self.video_issues.iter().any(|(p, _)| p == pos)
            })
            || self.video_issues.len() > 128
            || self.video_issues.windows(2).any(|w| w[0].0 >= w[1].0)
            || self.video_issues.iter().any(|&(pos, _)| {
                mode != "deep"
                    || pos >= self.fragment_position.unwrap_or(size)
                    || pos % 4096 != 0
                    || pos.saturating_add(self.fragment_grid.unwrap_or(0)) >= size
            })
            || [
                self.fragment_limited,
                self.video_missing,
                self.video_uncertain,
                self.video_conflicting,
                self.video_incomplete,
            ]
            .into_iter()
            .flatten()
            .any(|count| {
                mode != "deep" || count > self.fragment_position.unwrap_or(size).div_ceil(4096)
            })
        {
            return Err("会话扫描断点无效，请检查来源或原会话".into());
        }
        Ok(())
    }
    pub fn fragment_note(&self) -> String {
        let mut parts = vec![];
        if !self.rebuilds.is_empty() {
            parts.push(format!(
                "发现 {} 段可尝试重建索引的视频，可在恢复工具中查看",
                self.rebuilds.len()
            ));
        }
        if let Some(n) = self.unreadable_blocks {
            parts.push(format!("本轮碎片扫描跳过 {n} 个不可读块"));
        }
        if let Some(n) = self.video_missing {
            parts.push(format!("{n} 处视频缺少可用索引或数据不全"));
        }
        if let Some(n) = self.video_uncertain {
            parts.push(format!("{n} 处视频无法确认断点或帧结构"));
        }
        if let Some(n) = self.video_conflicting {
            parts.push(format!("{n} 处视频存在内容不同的匹配片段，已跳过"));
        }
        if let Some(n) = self.video_incomplete {
            parts.push(format!("{n} 处视频已匹配索引，但未定位到全部片段"));
        }
        if let Some(n) = self.fragment_limited {
            if n != 0 {
                parts.push(format!("{n} 处碎片检查达到处理上限"));
            }
        }
        for (offset, issue) in self.video_issues.iter().take(3) {
            let start = offset.saturating_add(self.fragment_grid.unwrap_or(0));
            let coverage = self
                .video_coverage
                .get(offset)
                .map(|(found, total)| format!("（已定位 {found}/{total} 样本字节）"))
                .unwrap_or_default();
            parts.push(format!(
                "视频起点 {start} 字节：{}{coverage}",
                issue.description()
            ));
        }
        parts.join("，")
    }
    pub fn note(&self) -> String {
        let mut parts = vec![];
        if !self.limit_reached.is_empty() {
            parts.push(
                match self.limit_reached.as_str() {
                    "reads" | "probes" => "元数据读取量或解析次数达到上限，请保存会话，改用分区扫描或分段深扫。",
                    "batch" | "index" | "candidates" => "本批结果已满，请先保存会话。深扫可分批续扫，快速扫描请在内存更充足时重新扫描。",
                    _ => "扫描暂停，请检查可用内存和介质连接，保存会话后继续。",
                }
                .to_string(),
            )
        }
        if self.sparse_skipped != 0 {
            parts.push(format!(
                "ext4 跳过 {} 次含空洞、未写入区段或映射不完整的记录，未读取预分配块的残留内容。",
                self.sparse_skipped
            ));
        }
        if self.restricted > 0 {
            parts.push(format!(
                "有 {} 次文件头检查受到限制，重复或残缺的文件头也计入次数。",
                self.restricted
            ));
            if self.reviewed < self.regions.len() {
                parts.push(format!(
                    "点击“补扫受限区域”继续检查剩余 {} 个区域。",
                    self.regions.len() - self.reviewed
                ))
            }
            if self.regions_truncated || self.regions.is_empty() {
                parts.push("记录位置不全，可重新深扫或补查目录。".into())
            }
            if self.review_limited > 0 {
                parts.push(format!("补扫中仍有 {} 项受限。", self.review_limited))
            }
        }
        let fragments = self.fragment_note();
        if !fragments.is_empty() {
            parts.push(format!("{fragments}。"));
        }
        if self.fragment_position.is_some() {
            parts.push("碎片重组可从断点继续。".into())
        }
        parts.join("")
    }
}
#[derive(Default)]
pub struct Index {
    pub rows: Vec<Hit>,
    /// 实时结果默认隐藏确认现存的项。新增与原名合并时同步，避免每次翻页都统计整个索引。
    pub(crate) present_count: usize,
    by_range: HashMap<Vec<(u64, u64)>, usize>,
    pub used: u64,
    spans: usize,
    reasons: usize,
    cap: u64,
    budget_rows: usize,
    budget_bytes: u64,
    memory_low: bool,
    pub(crate) merge_revision: u64,
    stale_replaced: usize,
}
enum Origin<'a> {
    Session,
    Scan(&'a str),
    Directory(&'a formats::Scope),
}

impl Index {
    fn lookup_summary(&self, before: usize) -> String {
        let added = self.rows.len() - before;
        let mut full = 0;
        let mut partial = 0;
        let mut unknown = 0;
        for hit in self.rows.iter().filter(|h| h.current != 1) {
            match hit.path_state.as_str() {
                "full" => full += 1,
                "partial" => partial += 1,
                _ => unknown += 1,
            }
        }
        format!("已停止深扫，已自动补找原名与目录，新增 {added} 项候选。\n除现存文件外，完整路径 {full} 项，部分路径 {partial} 项，原名未知 {unknown} 项。可从断点继续扫描。")
    }

    // The active interval with the furthest end witnesses every overlap
    // at the next start. Union the owners, not the intervals: one fragmented
    // file can connect otherwise disjoint clusters. Never enumerate all pairs.
    fn mark_conflicts(&mut self) {
        fn root(parents: &mut [usize], mut i: usize) -> usize {
            while parents[i] != i {
                parents[i] = parents[parents[i]];
                i = parents[i];
            }
            i
        }
        let mut spans = Vec::with_capacity(self.spans);
        for (i, h) in self.rows.iter_mut().enumerate() {
            if h.backup.is_none() {
                h.conflict_group = None;
                h.overlap_with = None;
                spans.extend(h.ranges.iter().map(|&(start, len)| (start, start + len, i)));
                spans.extend(
                    h.encoded
                        .iter()
                        .zip(&h.ranges)
                        .filter_map(|(part, &(_, len))| {
                            part.5.map(|start| (start, start + len, i))
                        }),
                );
            }
        }
        spans.sort_unstable();
        let mut parents: Vec<_> = (0..self.rows.len()).collect();
        let (mut end, mut owner) = (0, 0usize);
        for (start, next, i) in spans {
            if start < end && owner != i {
                self.rows[i].overlap_with.get_or_insert(owner + 1);
                self.rows[owner].overlap_with.get_or_insert(i + 1);
                let a = root(&mut parents, owner);
                let b = root(&mut parents, i);
                parents[a.max(b)] = a.min(b);
            }
            if next > end {
                end = next;
                owner = i;
            }
        }
        // Never lose the conflict flag or grade when the explanation would
        // exceed the index budget. A shorter explanation can reuse old space.
        self.refresh_budget(true);
        if self.rows.iter().any(|h| h.overlap_with.is_some()) {
            self.merge_revision += 1;
        }
        for (i, h) in self.rows.iter_mut().enumerate() {
            let Some(peer) = h.overlap_with else { continue };
            h.conflict_group = Some(root(&mut parents, i) + 1);
            if h.grade.as_str() < "C" {
                h.grade = "C".into();
            }
            let old_len = h.why.len();
            let prefix = format!("数据区重叠：与 #{peer} 共用数据块，原内容可能已被覆盖 · ");
            let reason = h
                .why
                .strip_prefix("数据区重叠：")
                .and_then(|s| s.split_once(" · "))
                .map_or(h.why.as_str(), |(_, rest)| rest);
            let growth = self.cap.min(2048 * MIB).saturating_sub(self.used) as usize;
            let available = (512 * MIB as usize)
                .saturating_sub(self.reasons)
                .min(MAX_CANDIDATE_COST.saturating_sub(h.cost()) as usize)
                .min(if self.memory_low { 0 } else { growth });
            let limit = (old_len + available).min(8192);
            if limit < prefix.len() {
                continue;
            }
            h.why = format!(
                "{prefix}{}",
                &reason[..reason.floor_char_boundary(limit - prefix.len())]
            );
            self.reasons = self.reasons.saturating_sub(old_len) + h.why.len();
            self.used = self.used.saturating_sub(old_len as u64) + h.why.len() as u64;
        }
    }
    fn refresh_budget(&mut self, import: bool) {
        let free = available();
        self.memory_low = free.is_some_and(|n| n < 64 * MIB);
        let mut cap = budget(free, self.used);
        if import && self.cap != 0 {
            // 导入期间只收紧上限，避免随输入量增加而反复扩大预算。
            cap = cap.min(self.cap);
        }
        self.cap = cap.max(self.used);
        self.budget_rows = 0;
        self.budget_bytes = 0;
    }

    fn check_budget(&mut self, cost: u64, import: bool) -> Result<()> {
        let growth = cost.saturating_sub(self.used);
        if self.cap == 0 || self.budget_rows >= 64 || self.budget_bytes + growth > 4 * MIB {
            self.refresh_budget(import);
        }
        if growth > 0 {
            if self.memory_low {
                return Err("memory".into());
            }
            if cost > self.cap {
                return Err(if import { "memory" } else { "batch" }.into());
            }
        }
        self.budget_rows += 1;
        self.budget_bytes += growth;
        Ok(())
    }

    fn reserve(&mut self, old: Option<&Hit>, h: &Hit, import: bool) -> Result<()> {
        let candidate_cost = h.cost();
        let cost = self.used - old.map_or(0, Hit::cost) + candidate_cost;
        let reasons = self.reasons - old.map_or(0, |h| h.why.len()) + h.why.len();
        let spans = self.spans
            + if old.is_some() {
                0
            } else {
                h.ranges.len() + h.encoded.iter().filter(|part| part.5.is_some()).count()
            };
        if old.is_none() && self.rows.len() >= 4_000_000
            || spans > 16_000_000
            || reasons > 512 * MIB as usize
            || cost > 2048 * MIB
            || h.why.len() > 8192
            || candidate_cost > MAX_CANDIDATE_COST
            || !Hit::names_fit(&h.name, &h.alternates)
        {
            return Err("index".into());
        }
        self.check_budget(cost, import)?;
        if old.is_some() {
            self.merge_revision += 1;
        } else {
            // 大索引避免接近内存预算时将整行缓冲区按两倍扩容。
            if self.rows.len() == self.rows.capacity() {
                let chunk = self.rows.len().clamp(16, 32_768);
                self.rows.try_reserve_exact(chunk).map_err(|_| "memory")?;
            }
            if h.backup.is_none() {
                self.by_range.try_reserve(1).map_err(|_| "memory")?;
            }
        }
        self.used = cost;
        self.spans = spans;
        self.reasons = reasons;
        self.present_count = self.present_count + usize::from(h.current == 1)
            - usize::from(old.is_some_and(|item| item.current == 1));
        Ok(())
    }
    // 每个备份有独立来源，(0, size) 仅在该文件内有效，不能按磁盘范围去重。
    pub(crate) fn add_wps(&mut self, mut h: Hit) -> Result<()> {
        self.reserve(None, &h, true)
            .map_err(|_| "备份目录超过当前内存预算，请选择较小的子目录")?;
        h.id = self.rows.len() + 1;
        self.rows.push(h);
        COUNT.store(self.rows.len() as u64, Relaxed);
        Ok(())
    }
    fn add(
        &mut self,
        src: &Source,
        mut row: Value,
        origin: Origin<'_>,
        v: Volume,
        publish_count: bool,
    ) -> Result<()> {
        let import = matches!(origin, Origin::Session);
        let mode = match origin {
            Origin::Scan(mode) => mode,
            Origin::Directory(_) => "quick",
            Origin::Session => "",
        };
        if !row.is_object() {
            return Err("候选记录无效".into());
        }
        let only = row["match_only"] == true;
        let video_alternative = !import && row["video_alternative"] == true;
        let residual = row["residual"] == true;
        if !import {
            row["mode"] = json!(mode);
            row["current"] = json!(u8::from(row["current"] == true));
        }
        let mut h: Hit = serde_json::from_value(row)?;
        if !import {
            // A backslash may be a literal Unix filename byte. Do not let a
            // label become a directory separator when reloading a session.
            for name in std::iter::once(&mut h.name).chain(&mut h.alternates) {
                if !valid_path(name) {
                    let old = name.clone();
                    *name = old
                        .split('/')
                        .map(|part| match part {
                            "" | "." | ".." => "_".to_string(),
                            _ => part.replace(['\\', ':'], "_"),
                        })
                        .collect::<Vec<_>>()
                        .join("/");
                    h.raw_names.remove(&old);
                    h.why.push_str(" · 原路径含无效分量，显示名已调整");
                }
            }
        }
        if v.part > 0 || v.base > 0 {
            let label = if v.part > 0 {
                format!("分区{}", v.part)
            } else {
                format!("找回卷_{}", v.base)
            };
            for r in &mut h.ranges {
                r.0 = r.0.checked_add(v.base).ok_or("分区偏移越界")?
            }
            for part in &mut h.encoded {
                if let Some(at) = &mut part.5 {
                    *at = at.checked_add(v.base).ok_or("副本偏移越界")?;
                }
            }
            if h.path_state != "unknown" {
                if !h.raw_names.is_empty() {
                    let prefix = formats::raw_hex(format!("{label}/").as_bytes());
                    h.raw_names = h
                        .raw_names
                        .into_iter()
                        .map(|(name, raw)| (format!("{label}/{name}"), format!("{prefix}{raw}")))
                        .collect();
                }
                for name in std::iter::once(&mut h.name).chain(h.alternates.iter_mut()) {
                    *name = format!("{label}/{name}")
                }
            }
            h.why += &format!(" · {label}");
        }
        if !h.valid(src, import)? {
            return Ok(());
        }
        if !import && h.encoded.is_empty() && h.name.contains(WPS) {
            wps::normalize(&mut h, &src.file)?;
        }
        if let Origin::Directory(scope) = origin {
            // Positions are absolute here, including partition and DUP offsets.
            // Filter every physical extent, not just the first logical byte.
            if h.path_state == "unknown"
                || !scope.matches_extension(&h.ext)
                || scope.align != 0 && !h.ranges[0].0.is_multiple_of(scope.align)
                || codec::physical(&h.ranges, &h.encoded)
                    .iter()
                    .any(|&(start, n)| {
                        start < scope.start || start + n > scope.end.unwrap_or(src.size)
                    })
            {
                return Ok(());
            }
        }
        if let Some(&index) = self.by_range.get(&h.ranges) {
            if import {
                return Err("候选范围重复".into());
            }
            let old = self.rows[index].clone();
            if old.encoded != h.encoded {
                return Ok(());
            }
            if only && h.current == 1 && old.mode != "deep" {
                return Ok(());
            }
            // 同一段数据可能被重新分配。现存记录只能确认尚无目录证据的深扫候选，
            // 不能覆盖已找到的删除记录或用户选定的名称。
            if h.current == 1
                && old.current == 0
                && (old.mode != "deep" || old.path_state != "unknown" || old.chosen != 0)
            {
                return Ok(());
            }
            if residual
                && (h.ext.is_empty()
                    || family(&h.ext) != family(&old.ext)
                        && format!("{}x", family(&h.ext)) != old.ext)
            {
                return Ok(());
            }
            if old.sample.is_some() && src.check_hit(&old).is_err() {
                let current = src.sample(&old.ranges, &old.encoded)?;
                if old.sample.as_ref() != Some(&current) {
                    // 来源内容已更换，旧名称、勾选和检查结论不可沿用。
                    h.id = old.id;
                    h.sample = Some(current);
                    h.selected = 0;
                    src.check_hit(&h)?;
                    self.reserve(Some(&old), &h, false)?;
                    self.rows[index] = h;
                    self.stale_replaced += 1;
                    return Ok(());
                }
                src.check_hit(&old)?;
            }
            let mut merged = old.clone();
            if h.path_state != "unknown" {
                let better = old.chosen == 0
                    && (old.path_state == "unknown"
                        || old.path_state == "partial" && h.path_state == "full"
                        || h.name.ends_with(&format!("/{}", old.name))
                        || old.current == 1 && h.current == 0 && h.path_state == old.path_state);
                if better {
                    merged.name = h.name.clone();
                    merged.ext = h.ext;
                    merged.path_state = h.path_state;
                    merged.current = h.current;
                    merged.time = h.time;
                    merged.why = if old.mode == "quick" {
                        h.why
                    } else {
                        format!(
                            "{} · 原名核对：{}",
                            old.why.split(" · 原名核对：").next().unwrap(),
                            h.why
                        )
                    };
                    if h.grade == "C" && old.grade.as_str() < "C" {
                        merged.grade = h.grade
                    }
                    merged.assessment.clear();
                    merged.assessment_detail.clear();
                }
                merged.raw_names.extend(h.raw_names);
                merged.alternates.clear();
                for s in [&old.name, &h.name]
                    .into_iter()
                    .chain(&old.alternates)
                    .chain(&h.alternates)
                {
                    if merged.alternates.len() < 16
                        && s != &merged.name
                        && !merged.alternates.contains(s)
                        && !(s == &old.name && old.path_state == "unknown")
                    {
                        merged.alternates.push(s.clone())
                    }
                }
            } else if video_alternative
                || !h.uncertain.is_empty()
                || h.grade == "D" && mode == "deep" && h.ranges.len() > 1
            {
                // A rescan can discover a competing copy for an earlier join.
                // Refresh its warning and digest without replacing a known path.
                if old.path_state == "unknown" && old.chosen == 0 {
                    merged.name = h.name;
                    merged.ext = h.ext;
                }
                merged.grade = h.grade;
                merged.uncertain = h.uncertain;
                merged.scan_sha256 = h.scan_sha256;
                merged.why = h.why;
            } else if h.current == 1 && old.current == 0 {
                // 目录项缺失时，文件系统仍可通过在用 inode 和完整数据区间确认现存。
                // 沿用特征名、扩展名和勾选状态，计数与其他合并一并提交。
                merged.current = 1;
                merged.why = format!("{} · 原名核对：{}", old.why, h.why);
            } else if mode != "quick"
                && old.mode == "quick"
                && old.name.starts_with("inode_")
                && old.ext == "bin"
                && !h.ext.is_empty()
            {
                merged.name = format!("{}.{}", old.name.trim_end_matches(".bin"), h.ext);
                merged.ext = h.ext;
                merged.why += &format!(" · {}", h.why)
            } else {
                return Ok(());
            }
            merged.retain_names();
            self.reserve(Some(&old), &merged, false)?;
            self.rows[index] = merged;
            return Ok(());
        }
        if only && !import {
            return Ok(());
        }
        if !import && src.raw {
            h.sample = Some(src.sample(&h.ranges, &h.encoded)?)
        }
        let id = self.rows.len();
        self.reserve(None, &h, import)?;
        h.id = id + 1;
        self.by_range.insert(h.ranges.clone(), id);
        self.rows.push(h);
        if publish_count {
            COUNT.store(id as u64 + 1, Relaxed);
        }
        Ok(())
    }
    pub fn item(&self, id: usize) -> Result<&Hit> {
        self.rows
            .get(id.wrapping_sub(1))
            .ok_or_else(|| "找不到该候选".into())
    }
}

/// 补扫只累计本轮待检查的区间，跨区跳过的磁盘空间不计入进度。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReviewProgress {
    pub regions: usize,
    pub completed: usize,
    pub total: u64,
    pub processed: u64,
    cursor: u64,
}

impl ReviewProgress {
    fn pending(points: &BTreeMap<String, Point>) -> Self {
        let mut progress = Self::default();
        for point in ["free", "deep"].iter().filter_map(|mode| points.get(*mode)) {
            for (i, &(start, end)) in point.regions.iter().enumerate().skip(point.reviewed) {
                let begin = if i == point.reviewed {
                    point.review_cursor.unwrap_or(start)
                } else {
                    start
                };
                progress.regions += 1;
                progress.total += end.saturating_sub(begin);
            }
        }
        progress
    }

    fn advance(&mut self, position: u64, end: u64) {
        let position = position.min(end);
        if position > self.cursor {
            self.processed += position - self.cursor;
            self.cursor = position;
        }
    }

    fn finish_segment(&mut self, resume: Option<u64>, end: u64) {
        self.advance(resume.unwrap_or(end), end);
        self.completed += usize::from(resume.is_none());
    }
}

/// 原名核对会合并已有记录，核对量与新增候选数量分别统计。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NameProgress {
    pub volume: usize,
    pub volumes: usize,
    pub position: Option<u64>,
    pub records: u64,
}

/// 受限区域已经全部补扫并保存进度，仅随后的原名核对未完成。
#[derive(Debug)]
pub struct ReviewLookupError(pub Box<dyn std::error::Error + Send + Sync>);

impl std::fmt::Display for ReviewLookupError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl std::error::Error for ReviewLookupError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(self.0.as_ref())
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ScanStage {
    #[default]
    Main,
    Directories(NameProgress),
    Names(NameProgress),
    Review(ReviewProgress),
    Video(jiyi_core::VideoProgress),
}

// 与普通任务计数器共用生命周期。实时任务使用各自的 ScanSnapshot。
static SCAN_STAGE: std::sync::Mutex<ScanStage> = std::sync::Mutex::new(ScanStage::Main);

pub fn scan_stage() -> ScanStage {
    *SCAN_STAGE.lock().unwrap_or_else(|e| e.into_inner())
}

pub(crate) fn set_scan_stage(stage: ScanStage) {
    *SCAN_STAGE.lock().unwrap_or_else(|e| e.into_inner()) = stage;
}

impl ScanStage {
    /// 定向扫描扣除起点，补扫按有效区间累计。原名核对没有可推算的字节总量。
    pub fn processed_range(self, position: u64, bound: u64, start: u64) -> (u64, u64) {
        match self {
            Self::Main => (position.saturating_sub(start), bound.saturating_sub(start)),
            Self::Directories(_) | Self::Names(_) => (0, 0),
            Self::Review(review) => (review.processed, review.total),
            Self::Video(video) => (video.processed, video.total),
        }
    }

    fn publish(&self, observer: Option<&live::Observer>, position: Option<u64>, count: usize) {
        if let Some(observer) = observer {
            observer.progress(position, count, *self);
        } else if *self != Self::Main {
            set_scan_stage(*self);
        }
    }
}

/// 逐个处理受限区域；单次引擎调用返回续扫游标时自动继续，直到全部区域清空。
fn review_regions(
    points: &mut BTreeMap<String, Point>,
    mut execute: impl FnMut(&str, u64, u64, &formats::Scope) -> Result<(u64, Option<u64>)>,
) -> Result<()> {
    for mode in ["free", "deep"] {
        let Some(p) = points.get_mut(mode) else {
            continue;
        };
        while let Some(&(a, b)) = p.regions.get(p.reviewed) {
            let start = p.review_cursor.unwrap_or(a);
            let (n, cursor) = execute(mode, start, b, &p.scope)?;
            p.review_limited = p.review_limited.saturating_add(n);
            if let Some(next) = cursor {
                if next <= start || next >= b {
                    return Err("无效区域断点".into());
                }
                p.review_cursor = Some(next);
                continue;
            }
            p.review_cursor = None;
            p.reviewed += 1;
        }
    }
    Ok(())
}
pub struct Session {
    pub src: Source,
    pub mode: String,
    pub points: BTreeMap<String, Point>,
    pub index: Index,
    pub notice: String,
    pub found: Option<discover::Found>,
}

pub(crate) fn check_session_path(path: &Path) -> Result<()> {
    if !path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("jiyi"))
    {
        return Err("请选择扩展名为 .jiyi 的扫描会话文件。".into());
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ScanOutcome {
    Completed,
    Stopped,
}

// 仅允许停止后自动补名这一段接受第二次中断，不重置任何进度计数。
struct RestoreStop;
impl Drop for RestoreStop {
    fn drop(&mut self) {
        request_stop();
    }
}

impl Session {
    pub fn new(src: Source) -> Self {
        let mode = if src.parts.is_empty() {
            "deep"
        } else {
            "quick"
        }
        .into();
        Self {
            src,
            mode,
            points: BTreeMap::new(),
            index: Index::default(),
            notice: String::new(),
            found: None,
        }
    }
    pub fn volumes(&self) -> Vec<Volume> {
        match &self.found {
            Some(v) => vec![Volume {
                part: 0,
                base: v.base,
                len: v.len,
                free: false,
            }],
            None => self.src.parts.clone(),
        }
    }
    pub fn discover(&mut self, scope: &formats::Scope) -> Result<Vec<discover::Found>> {
        if self.src.partial.is_some() {
            return Err("未完成镜像仅支持深扫".into());
        }
        self.src.check()?;
        TOTAL.store(scope.end.unwrap_or(self.src.size), Relaxed);
        let items = discover::search(
            &self.src.file,
            self.src.size,
            scope.start,
            scope.end.unwrap_or(self.src.size),
            |pos| {
                POSITION.store(pos, Relaxed);
                !stopped()
            },
        )?;
        self.src.check()?;
        Ok(items)
    }
    fn volume_at(&self, offset: &str) -> Result<discover::Found> {
        if self.src.partial.is_some() {
            return Err("未完成镜像仅支持深扫".into());
        }
        let volume = discover::select(&self.src.file, self.src.size, offset)?;
        if discover::is_container(&volume.fs) {
            return Err("请先选择 LVM 逻辑卷或使用凭据解锁加密卷".into());
        }
        Ok(volume)
    }
    pub fn select_volume(&mut self, base: Option<&str>) -> Result<()> {
        self.src.check()?;
        let found = base.map(|n| self.volume_at(n)).transpose()?;
        if found != self.found {
            self.points.remove("quick");
            if let Some(deep) = self.points.get_mut("deep") {
                deep.directories_done = false;
            }
        }
        self.found = found;
        Ok(())
    }
    pub fn configure(&mut self, mode: &str, scope: formats::Scope) -> Result<()> {
        scope.validate(self.src.size)?;
        if !matches!(mode, "free" | "deep") {
            return Err("指定类型、范围及对齐仅适用于深扫".into());
        }
        if mode == "free" && scope.needs_directory() {
            return Err("所选格式需要目录记录，请使用全部区域深扫".into());
        }
        let point = self.points.entry(mode.into()).or_default();
        if scope != point.scope {
            *point = Point {
                position: scope.start,
                scope,
                ..Point::default()
            };
        }
        Ok(())
    }
    pub fn meta(&self) -> Value {
        let s = &self.src;
        let p = self.points.get(&self.mode).cloned().unwrap_or_default();
        json!({
            "found_volume":self.found, "version": VERSION, "agreement": POLICY, "source": s.path.to_string_lossy(),
            "source_kind":s.description(), "identity": s.identity, "bytes": s.size, "mode": self.mode,
            "position": p.position, "complete": p.complete,
            "partial_warning": if s.partial.is_some() { s.warning() } else { "" },
            "opened_writable": s.opened, "active_writable": s.writable,
            "was_writable": s.was_writable, "checkpoints": self.points,
            "live_changes": s.drift, "limit_reached": p.limit_reached, "region_hashes": s.regions
        })
    }
    pub fn save(&mut self, target: &Target, file: &Path) -> Result<()> {
        // CLI interruption still needs to persist the last checkpoint.
        self.save_with_control(target, file, || Ok(()))
    }
    pub fn save_with_control(
        &mut self,
        target: &Target,
        file: &Path,
        check: impl Fn() -> Result<()>,
    ) -> Result<()> {
        if self.mode == "wps" {
            return Err("WPS 版本请直接另存副本".into());
        }
        check_session_path(file)?;
        target.check(&self.src)?;
        self.src.check()?;
        atomic_new(
            &target.dir.join(file.file_name().ok_or("请选择会话文件名")?),
            |f| {
                let mut p = Process::spawn(
                    command("session-save")?
                        .stdin(Stdio::piped())
                        .stdout(f.try_clone()?),
                )?;
                let mut input = io::BufWriter::new(p.input());
                let mut meta = self.meta();
                meta["schema"] = json!(jiyi_core::SESSION_SCHEMA);
                meta["session_format"] = json!(jiyi_core::SESSION_FORMAT);
                if !self.points.contains_key(&self.mode) {
                    meta["checkpoints"][&self.mode] = json!(Point::default());
                }
                check()?;
                send(&mut input, &meta)?;
                for h in &self.index.rows {
                    check()?;
                    send(&mut input, h)?
                }
                input.write_all(b"\n")?;
                input.flush()?;
                drop(input);
                p.finish()?;
                self.src.check()?;
                check()
            },
        )
    }
    fn header(&self, meta: &Value) -> Result<BTreeMap<String, Point>> {
        jiyi_core::validate_session_header(meta)?;
        if meta["identity"] != self.src.identity || meta["bytes"] != self.src.size {
            let changed = ["开头", "中间", "末尾"]
                .iter()
                .enumerate()
                .filter_map(|(i, s)| {
                    meta["region_hashes"][i]
                        .as_str()
                        .filter(|v| *v != self.src.regions[i])
                        .map(|_| *s)
                })
                .collect::<Vec<_>>()
                .join("、");
            let detail = if changed.is_empty() {
                String::new()
            } else {
                format!("{changed}抽样已变化。")
            };
            let saved_bytes = number(meta, "bytes");
            let reason = if saved_bytes != self.src.size {
                "来源容量不同，请核对当时选择的是整盘还是分区。"
            } else {
                "容量相同，抽样内容不同。请核对设备和分区。"
            };
            let writable = if self.src.was_writable
                || meta["was_writable"] == true
                || meta["opened_writable"] == true
            {
                "检测到来源曾可写挂载。系统日志或缓存写入可能改变抽样。\n"
            } else {
                ""
            };
            let saved_path = match field(meta, "source") {
                "" => "会话未记录路径".into(),
                path => clean(path).chars().take(4096).collect::<String>(),
            };
            return Err(format!(
                "会话与来源不匹配。{reason}{detail}\n\n保存时    {saved_path}    {saved_bytes} 字节\n当前    {}    {} 字节\n\n{writable}请打开保存会话时的原分区、整盘或镜像再载入。若来源已改变，请停止写入，将当前来源制作成镜像后重新扫描。",
                clean(&self.src.path.to_string_lossy()), self.src.size
            ).into());
        }
        let mode = field(meta, "mode");
        let points: BTreeMap<String, Point> = serde_json::from_value(meta["checkpoints"].clone())
            .map_err(|_| "会话缺少有效的扫描断点")?;
        let position = meta["position"].as_u64().ok_or("会话缺少扫描进度")?;
        let complete = meta["complete"].as_bool().ok_or("会话状态无效")?;
        let point = points.get(mode).ok_or("会话缺少当前扫描模式的断点")?;
        if point.position != position
            || point.complete != complete
            || point.limit_reached != field(meta, "limit_reached")
        {
            return Err("会话扫描断点无效，当前模式的进度记录不一致".into());
        }
        for (k, p) in &points {
            p.validate(self.src.size, k)?;
        }
        Ok(points)
    }
    pub fn load(&mut self, path: &Path, partial: bool) -> Result<()> {
        check_session_path(path)?;
        self.src.verify()?;
        let input = regular(path)?;
        if input.metadata()?.len() > 4096 * MIB {
            return Err("会话超过 4 GiB".into());
        }
        let mut child =
            Process::spawn(command("session-load")?.stdin(input).stdout(Stdio::piped()))?;
        let mut header = None;
        let mut index = Index::default();
        index.refresh_budget(true);
        let volume = self.whole();
        let mut lines = child.output();
        let mut line = String::new();
        while read_record(&mut lines, &mut line)? {
            running()?;
            if line == "\n" {
                continue;
            }
            let (_, data) = line.split_once('\t').ok_or("无效会话行")?;
            let row = serde_json::from_str(data)?;
            if header.is_some() {
                if let Err(error) = index.add(&self.src, row, Origin::Session, volume, true) {
                    return Err(match error.to_string().as_str() {
                        "memory" | "batch" => {
                            "载入会话的内存不足，请选择较小的会话或在可用内存更充足的设备上打开。"
                                .into()
                        }
                        "index" => "会话候选超出索引上限，请选择分批保存的较小会话。".into(),
                        _ => format!("会话第 {} 条候选无效：{error}", index.rows.len() + 1).into(),
                    });
                }
            } else {
                let points = self.header(&row)?;
                header = Some((row, points))
            }
        }
        let mut truncated = false;
        if let Err(err) = child.finish() {
            if !partial || index.rows.is_empty() || !err.to_string().starts_with("partial:") {
                return Err(err);
            }
            truncated = true;
            for h in &mut index.rows {
                h.selected = 0
            }
        }
        running()?;
        self.src.check()?;
        let (meta, points) = header.ok_or("会话没有记录")?;
        let found: Option<discover::Found> = serde_json::from_value(meta["found_volume"].clone())?;
        if let Some(v) = &found {
            if self.volume_at(&format!("{}:{}", v.base, v.len))? != *v {
                return Err("会话中的找回卷已变化，请重新查找分区".into());
            }
        }
        self.found = found;
        self.points = if truncated { BTreeMap::new() } else { points };
        self.mode = field(&meta, "mode").into();
        self.src.was_writable |= meta["was_writable"] == true || meta["opened_writable"] == true;
        self.src.drift |= meta["live_changes"] == true;
        index.mark_conflicts();
        self.index = index;
        self.notice.clear();
        if truncated {
            self.notice =
                "会话已截断，无法校验完整性。已清空选择和扫描断点，恢复前请核对候选文件。".into();
        }
        Ok(())
    }
    fn whole(&self) -> Volume {
        Volume {
            base: 0,
            len: self.src.size,
            part: 0,
            free: false,
        }
    }
    fn execute_observed(
        &mut self,
        action: &str,
        volume: Volume,
        start: u64,
        review: Option<(u64, &formats::Scope)>,
        mut observer: Option<&mut live::Observer>,
        stage: &mut ScanStage,
    ) -> Result<(u64, Option<u64>)> {
        if let Some(o) = observer.as_mut() {
            o.service(&mut self.src, &self.index)?
        } else {
            running()?
        }
        let directory = matches!(stage, ScanStage::Directories(_));
        let scope = directory.then(|| self.points["deep"].scope.clone());
        let origin = |mode| match &scope {
            Some(scope) => Origin::Directory(scope),
            None => Origin::Scan(mode),
        };
        let lookup = matches!(action, "names" | "link" | "link-free");
        let fragments = action == "fragments";
        let mode = if lookup {
            "quick"
        } else if fragments {
            "deep"
        } else {
            action
        };
        let mut cmd = command(if action == "quick" {
            "quick-encoded"
        } else {
            action
        })?;
        cmd.args([volume.len, start, volume.base].map(|n| n.to_string()))
            .stdout(Stdio::piped());
        let end = review.map(|(end, _)| end);
        if let Some(n) = end {
            cmd.arg(n.to_string());
        }
        if matches!(action, "free" | "deep") {
            // 补扫的断点表由 review_regions 持有，沿用该模式原有的类型、边界和对齐。
            let scope = review
                .map(|(_, scope)| scope)
                .or_else(|| self.points.get(action).map(|point| &point.scope));
            if let Some(scope) = scope.filter(|scope| !scope.is_default()) {
                cmd.arg(format!("scope={}", serde_json::to_string(scope)?));
            }
        }
        self.src.file.attach(&mut cmd, !lookup)?;
        if lookup {
            cmd.stdin(Stdio::piped());
        }
        let mut proc = Process::spawn(&mut cmd)?;
        let mut limited = 0;
        let mut cursor = None;
        let mut temporary = Point::default();
        let point = if directory || lookup || review.is_some() {
            &mut temporary
        } else {
            self.points.entry(mode.into()).or_default()
        };
        let prior = point.fragment_limited.unwrap_or(0);
        let missing = point.video_missing.unwrap_or(0);
        let uncertain = point.video_uncertain.unwrap_or(0);
        let conflicting = point.video_conflicting.unwrap_or(0);
        let incomplete = point.video_incomplete.unwrap_or(0);
        // Commit diagnostics only with the checkpoint for their scan window.
        let mut pending_issues = Vec::new();
        let mut pending_coverage = BTreeMap::new();
        let mut pending_rebuilds = Vec::new();
        self.index.refresh_budget(false);
        // Leave room for signatures even on volumes with millions of live entries.
        let directory_cap = scope
            .as_ref()
            .filter(|s| s.has_signatures())
            .map(|_| self.index.used + self.index.cap.saturating_sub(self.index.used) / 2);
        let control = observer.as_ref().map(|o| o.control.clone());
        proc.monitor_with(control.as_ref(), |p| {
            if lookup {
                if let Some(o) = observer.as_mut() {
                    o.targets(p.input(), &mut self.src, &self.index, volume)?
                } else {
                    let mut input = io::BufWriter::new(p.input());
                    for h in &self.index.rows {
                        if let Some((offset, n)) = h.lookup_target(volume) {
                            input.write_all(&offset.to_le_bytes())?;
                            input.write_all(&n.to_le_bytes())?
                        }
                    }
                    input.flush()?;
                }
            }
            let mut lines = p.output();
            let mut line = String::new();
            loop {
                stage.publish(
                    observer.as_deref(),
                    (!lookup && !directory).then_some(point.position),
                    self.index.rows.len(),
                );
                if let Some(o) = observer.as_mut() {
                    line = o.line(&mut lines, &mut self.src, &self.index)?;
                    if line.is_empty() {
                        break;
                    }
                } else {
                    if !read_record(&mut lines, &mut line)? {
                        break;
                    }
                    running()?;
                }
                let row: Value = serde_json::from_str(&line)?;
                if fragments && row.get("video_progress").is_some() {
                    // Nested passes may revisit the entire device. Never move the
                    // resumable scan cursor or commit pending issues here.
                    let video: jiyi_core::VideoProgress =
                        serde_json::from_value(row["video_progress"].clone())?;
                    if video.total == 0 || video.processed > video.total {
                        return Err("视频重组进度无效".into());
                    }
                    set_scan_stage(ScanStage::Video(video));
                    continue;
                }
                if fragments && row.get("video_issue").is_some() {
                    let offset = row["video_start"]
                        .as_u64()
                        .filter(|&p| p < volume.len && p % 4096 == 0)
                        .ok_or("大视频起点无效")?;
                    if point.video_issues.len() + pending_issues.len() < 128 {
                        let issue = serde_json::from_value(row["video_issue"].clone())?;
                        let key = volume.base + offset;
                        pending_issues.push((key, issue));
                        if let (Some(found), Some(total)) =
                            (row["video_located"].as_u64(), row["video_total"].as_u64())
                        {
                            if found <= total && total > 0 && total <= volume.len {
                                pending_coverage.insert(key, (found, total));
                            }
                        }
                        if let Some(value) = row.get("rebuild") {
                            let mut plan: RebuildVideo = serde_json::from_value(value.clone())?;
                            if !plan.valid(volume.len) {
                                return Err("视频重建范围无效".into());
                            }
                            plan.ranges[0].0 += volume.base;
                            pending_rebuilds.push(plan);
                        }
                    }
                    continue;
                }
                if row.get("position").is_none() {
                    if let Some(limit) = row["limit"].as_str() {
                        return Err(limit.to_owned().into());
                    }
                }
                if let Some(n) = row["sparse_skipped"].as_u64() {
                    if lookup || directory {
                        if self.notice.is_empty() {
                            self.notice =
                                format!("ext4 路径核对时跳过 {n} 次含空洞、未写入或不完整的映射。");
                        }
                    } else {
                        point.sparse_skipped = point.sparse_skipped.saturating_add(n);
                    }
                }
                if let Some(n) = row["skipped_extents"].as_u64() {
                    self.notice = format!("{} · {n} 个区段", field(&row, "reason"));
                }
                if let (ScanStage::Review(progress), Some(end), Some(offset)) =
                    (&mut *stage, end, row["position"].as_u64())
                {
                    progress.advance(offset, end);
                }
                if let Some(pos) = row["review_resume"].as_u64() {
                    if end != row["end"].as_u64() || pos <= start || pos >= end.unwrap_or(0) {
                        return Err("无效区域断点".into());
                    }
                    cursor = Some(pos);
                    limited += number(&row, "limited");
                    continue;
                }
                if let Some(n) = row["restricted"].as_u64() {
                    if end.is_some() {
                        limited += n;
                        continue;
                    }
                    if let Some(offset) = row["position"].as_u64() {
                        point.position = volume.base + offset;
                        if observer.is_none() {
                            POSITION.store(point.position, Relaxed);
                        }
                    }
                    let region = (number(&row, "start"), number(&row, "end"));
                    if point.regions.last() != Some(&region) {
                        point.restricted = point.restricted.saturating_add(n);
                        if point.regions.len() < 8192 {
                            point.regions.push(region)
                        } else {
                            point.regions_truncated = true
                        }
                    }
                    continue;
                }
                if let Some(offset) = row["position"].as_u64() {
                    let position = volume.base + offset;
                    if let ScanStage::Names(names) | ScanStage::Directories(names) = stage {
                        names.position = Some(offset);
                    }
                    if observer.is_none() && !directory {
                        POSITION.store(position, Relaxed);
                    }
                    if fragments && offset > 0 {
                        set_scan_stage(ScanStage::Main);
                        point.fragment_position = (offset < volume.len).then_some(offset);
                        let counter = |prior: u64, key: &str| {
                            let count = prior.saturating_add(number(&row, key));
                            (count != 0).then_some(count)
                        };
                        point.fragment_limited = counter(prior, "fragment_limited");
                        point.video_missing = counter(missing, "video_missing");
                        point.video_uncertain = counter(uncertain, "video_uncertain");
                        point.video_conflicting = counter(conflicting, "video_conflicting");
                        point.video_incomplete = counter(incomplete, "video_incomplete");
                        let grid = number(&row, "fragment_grid");
                        if grid >= 4096
                            || !grid.is_multiple_of(512)
                            || point.fragment_grid.is_some_and(|previous| previous != grid)
                        {
                            return Err("碎片扫描对齐已变化，请重新扫描".into());
                        }
                        point.fragment_grid = Some(grid);
                        let bad = number(&row, "unreadable_blocks");
                        point.unreadable_blocks = (bad > 0).then_some(bad);
                        point.video_issues.append(&mut pending_issues);
                        point.video_coverage.append(&mut pending_coverage);
                        point.rebuilds.append(&mut pending_rebuilds);
                    } else if !lookup && !fragments && end.is_none() {
                        point.position = position
                    }
                    if let Some(limit) = row["limit"].as_str() {
                        return Err(limit.to_owned().into());
                    }
                    continue;
                }
                if directory_cap.is_some_and(|cap| self.index.used >= cap) {
                    return Err("目录预扫已达到索引预算，可缩小范围或单独快速扫描".into());
                }
                let restart = row["ranges"][0][0].as_u64();
                if let Err(e) =
                    self.index
                        .add(&self.src, row, origin(mode), volume, observer.is_none())
                {
                    if !lookup && !fragments && end.is_none() && action != "quick" {
                        point.position = restart.unwrap_or(point.position)
                    }
                    return Err(e);
                }
                if let ScanStage::Names(names) | ScanStage::Directories(names) = stage {
                    names.records += 1;
                }
            }
            Ok(())
        })?;
        proc.finish()?;
        Ok((limited, cursor))
    }
    pub fn names(&mut self, manual: bool) -> Result<()> {
        let result = self.names_observed(manual, None);
        self.index.mark_conflicts();
        result
    }
    fn names_observed(
        &mut self,
        manual: bool,
        mut observer: Option<&mut live::Observer>,
    ) -> Result<()> {
        let volumes = self.volumes();
        if volumes.is_empty() {
            if manual {
                return Err("未识别到支持原名查找的目录结构".into());
            }
            return Ok(());
        }
        self.src.check()?;
        let action = if manual {
            "names"
        } else if self.mode == "free" {
            "link-free"
        } else {
            "link"
        };
        let mut stage = ScanStage::Names(NameProgress {
            volumes: volumes.len(),
            ..Default::default()
        });
        for (i, v) in volumes.into_iter().enumerate() {
            if let ScanStage::Names(names) = &mut stage {
                names.volume = i + 1;
                names.position = None;
            }
            stage.publish(observer.as_deref(), None, self.index.rows.len());
            if let Err(error) =
                self.execute_observed(action, v, 0, None, observer.as_deref_mut(), &mut stage)
            {
                return Err(match error.to_string().as_str() {
                    "batch" | "memory" | "index" => {
                        "索引已达到内存预算，请保存会话，在可用内存更充足时补找原名。".into()
                    }
                    "reads" | "probes" => {
                        "原名核对达到元数据读取或解析上限，请保存会话并按分区扫描。".into()
                    }
                    _ => error,
                });
            }
        }
        self.src.check()
    }
    pub fn can_continue_batch(&self) -> bool {
        matches!(self.mode.as_str(), "free" | "deep")
            && !self.index.rows.is_empty()
            && self.points.get(&self.mode).is_some_and(|p| {
                p.scope.has_signatures()
                    && matches!(p.limit_reached.as_str(), "candidates" | "index" | "batch")
                    && p.position < p.scope.end.unwrap_or(self.src.size)
            })
    }
    pub fn next_batch(&mut self) -> Result<()> {
        if !self.can_continue_batch() {
            return Err("仅在本批深扫结果已满时使用分批续扫".into());
        }
        if available().is_some_and(|n| n < 128 * MIB) {
            return Err("当前可用内存不足 128 MiB，已保留本批结果，请释放内存后重试。".into());
        }
        let p = &self.points[&self.mode];
        self.src.check()?;
        let position = p.position;
        let scope = p.scope.clone();
        self.points.clear();
        self.points.insert(
            self.mode.clone(),
            Point {
                position,
                batch_start: Some(position),
                scope,
                ..Point::default()
            },
        );
        self.index = Index::default();
        Ok(())
    }
    pub fn scan(&mut self, mode: &str) -> Result<()> {
        self.scan_from(mode, false)
    }
    pub fn scan_from(&mut self, mode: &str, restart: bool) -> Result<()> {
        self.observed(mode, restart, None).map(|_| ())
    }
    pub(crate) fn observed(
        &mut self,
        mode: &str,
        restart: bool,
        observer: Option<&mut live::Observer>,
    ) -> Result<ScanOutcome> {
        let result = self.scan_inner(mode, restart, observer);
        self.index.mark_conflicts();
        result
    }
    fn scan_directories(
        &mut self,
        mut observer: Option<&mut live::Observer>,
    ) -> Result<ScanOutcome> {
        let volumes = self.volumes();
        let mut stage = ScanStage::Directories(NameProgress {
            volumes: volumes.len(),
            ..Default::default()
        });
        let mut failures = Vec::new();
        for (i, volume) in volumes.into_iter().enumerate() {
            if let ScanStage::Directories(progress) = &mut stage {
                progress.volume = i + 1;
                progress.position = None;
            }
            stage.publish(observer.as_deref(), None, self.index.rows.len());
            let result = self.execute_observed(
                "quick",
                volume,
                0,
                None,
                observer.as_deref_mut(),
                &mut stage,
            );
            self.src.check()?;
            if observer
                .as_ref()
                .map_or_else(stopped, |o| o.control.stopping())
            {
                self.notice = "已停止目录快扫，已保留结果。继续深扫时会重新核对目录。".into();
                return Ok(ScanOutcome::Stopped);
            }
            if let Err(error) = result {
                let reason = error.to_string();
                let point = self.points.get_mut("deep").unwrap();
                if matches!(
                    reason.as_str(),
                    "memory" | "index" | "batch" | "reads" | "probes" | "candidates"
                ) && (!point.scope.has_signatures() || reason == "memory")
                {
                    point.limit_reached = reason;
                    self.notice =
                        "目录快扫达到上限，已保留结果。请缩小扫描范围或按分区扫描。".into();
                    return Ok(ScanOutcome::Completed);
                }
                failures.push(format!("卷 {}：{error}", i + 1));
            }
        }
        let point = self.points.get_mut("deep").unwrap();
        point.directories_done = failures.is_empty();
        if !point.directories_done {
            let warning = format!(
                "目录快扫未完成，依赖目录的结果可能不全。{}",
                failures.join("，")
            );
            if !point.scope.has_signatures() && self.index.rows.is_empty() {
                return Err(warning.into());
            }
            if !point.scope.has_signatures() {
                point.limit_reached = "engine".into();
            }
            self.notice = warning;
        }
        Ok(ScanOutcome::Completed)
    }

    fn scan_inner(
        &mut self,
        mode: &str,
        restart: bool,
        mut observer: Option<&mut live::Observer>,
    ) -> Result<ScanOutcome> {
        if !MODES.contains(&mode)
            || mode == "quick" && self.volumes().is_empty()
            || mode == "free" && !self.src.parts.iter().any(|v| v.free)
        {
            return Err("当前来源不支持该方式，请使用全部区域深扫".into());
        }
        self.src.verify()?;
        self.mode = mode.into();
        self.notice.clear();
        if observer.is_none() {
            COUNT.store(self.index.rows.len() as u64, Relaxed);
        }
        let p = self.points.entry(self.mode.clone()).or_default();
        if restart || mode == "quick" || p.complete {
            *p = Point {
                position: p.scope.start,
                scope: p.scope.clone(),
                ..Point::default()
            }
        }
        p.limit_reached.clear();
        let start = p.position;
        let bound = p.scope.end.unwrap_or(self.src.size);
        if observer.is_none() {
            TOTAL.store(bound, Relaxed);
        }
        let signatures = p.scope.has_signatures();
        let needs_directory = p.scope.needs_directory();
        let begin_directory = mode == "deep" && !p.directories_done && p.batch_start.is_none();
        if mode == "deep" && (self.src.partial.is_some() || self.volumes().is_empty()) {
            if !signatures {
                return Err("所选格式需要文件系统目录记录，当前来源没有可用目录，请先查找分区或选择其他类型".into());
            }
            if needs_directory {
                self.notice = "当前来源没有可用目录，仅按所选文件特征扫描。".into();
            }
        } else if begin_directory {
            if !restart && self.points.get("quick").is_some_and(|q| q.complete) {
                self.points.get_mut("deep").unwrap().directories_done = true;
            } else {
                let outcome = self.scan_directories(observer.as_deref_mut())?;
                if observer.is_none() {
                    set_scan_stage(ScanStage::Main);
                }
                if outcome == ScanOutcome::Stopped || !self.points["deep"].limit_reached.is_empty()
                {
                    return Ok(outcome);
                }
            }
        }
        if mode == "deep" && !signatures {
            let point = self.points.get_mut("deep").unwrap();
            point.position = bound;
            point.complete = true;
            if self.notice.is_empty() {
                self.notice = "所选类型依赖文件系统记录，已完成目录快扫。".into();
            }
            return Ok(ScanOutcome::Completed);
        }
        let mut stage = ScanStage::Main;
        let result = if mode == "quick" {
            self.volumes().into_iter().try_for_each(|v| {
                self.execute_observed(mode, v, 0, None, observer.as_deref_mut(), &mut stage)
                    .map(|_| ())
            })
        } else {
            self.execute_observed(
                mode,
                self.whole(),
                start,
                None,
                observer.as_deref_mut(),
                &mut stage,
            )
            .map(|_| ())
        };
        self.src.check()?;
        let point = self.points.get_mut(mode).unwrap();
        if let Err(e) = result {
            let reason = e.to_string();
            let was_stopped = observer
                .as_ref()
                .map_or_else(stopped, |o| o.control.stopping());
            if was_stopped {
                // 完整核对会新增目录候选。定向、空闲块和分批扫描只关联已有结果。
                let full_lookup =
                    mode == "deep" && point.scope.is_default() && point.batch_start.is_none();
                if mode != "quick"
                    && !self.index.rows.is_empty()
                    && !self.volumes().is_empty()
                    && observer
                        .as_ref()
                        .is_none_or(|o| o.control.begin_lookup_after_stop())
                {
                    let _restore = observer.is_none().then(|| {
                        STOP.store(false, Relaxed);
                        RestoreStop
                    });
                    let before = self.index.rows.len();
                    let result = self.names_observed(full_lookup, observer.as_deref_mut());
                    let next = if observer.is_some() {
                        "可在“原目录”中点击“补找原名”。"
                    } else {
                        "可使用 --resume 和 --find-names 补找原名。"
                    };
                    let summary = match result {
                        Ok(()) if full_lookup => self.index.lookup_summary(before),
                        Ok(()) => {
                            format!("已停止深扫，已核对已有候选的原名。要查找更多目录记录，{next}")
                        }
                        Err(_)
                            if observer
                                .as_ref()
                                .map_or_else(stopped, |o| o.control.stopping()) =>
                        {
                            format!("已停止原名核对，已保留当前结果。{next}")
                        }
                        Err(e) => format!("已停止深扫，原名核对未完成。{next}{e}"),
                    };
                    self.notice = if self.notice.is_empty() {
                        summary
                    } else {
                        format!("{summary}\n{}", self.notice)
                    };
                    self.src.check()?;
                } else if mode == "quick" || self.index.rows.is_empty() {
                    self.notice = "已停止扫描，可继续查找文件。".into();
                } else if self.volumes().is_empty() {
                    self.notice = "已停止深扫，未识别到可核对原名的目录结构。".into();
                } else {
                    self.notice =
                        "已停止深扫，已跳过原名核对。需要原路径时请在“原目录”中点击“补找原名”。"
                            .into();
                }
                return Ok(ScanOutcome::Stopped);
            }
            if matches!(
                reason.as_str(),
                "index" | "batch" | "memory" | "candidates" | "backups" | "reads" | "probes"
            ) {
                point.limit_reached = reason;
                return Ok(ScanOutcome::Completed);
            }
            if reason.contains("SIGKILL") || reason.contains("memory allocation") {
                point.limit_reached = "engine".into();
                return Ok(ScanOutcome::Completed);
            }
            return Err(e);
        }
        point.complete = true;
        point.position = bound;
        if mode != "quick" && !self.index.rows.is_empty() {
            if let Err(e) = self.names_observed(false, observer.as_deref_mut()) {
                if observer
                    .as_ref()
                    .map_or_else(stopped, |o| o.control.stopping())
                {
                    self.notice = "已停止原名核对，当前结果可预览、保存和恢复。".into();
                    self.src.check()?;
                    return Ok(ScanOutcome::Stopped);
                }
                self.notice
                    .push_str(&format!("\n原名核对未完成，可稍后补找原名。{e}"));
                self.src.check()?;
            }
        }
        Ok(ScanOutcome::Completed)
    }
    pub fn review(&mut self) -> Result<()> {
        self.run_review(false)
    }

    /// 区分补扫与原名核对的错误，供桌面端显示对应的后续操作。
    pub fn review_for_ui(&mut self) -> Result<()> {
        self.run_review(true)
    }

    fn run_review(&mut self, distinguish_lookup_error: bool) -> Result<()> {
        self.src.verify()?;
        let old = self.index.rows.len();
        let volume = self.whole();
        let mut points = std::mem::take(&mut self.points);
        COUNT.store(old as u64, Relaxed);
        let mut stage = ScanStage::Review(ReviewProgress::pending(&points));
        let result = review_regions(&mut points, |mode, start, end, scope| {
            if let ScanStage::Review(progress) = &mut stage {
                progress.cursor = start;
            }
            set_scan_stage(stage);
            let result =
                self.execute_observed(mode, volume, start, Some((end, scope)), None, &mut stage)?;
            if let ScanStage::Review(progress) = &mut stage {
                progress.finish_segment(result.1, end);
            }
            set_scan_stage(stage);
            Ok(result)
        });
        self.points = points;
        self.index.mark_conflicts();
        result?;
        self.src.verify()?;
        if self.index.rows.len() == old {
            return Ok(());
        }
        match self.names_observed(false, None) {
            Err(error) if distinguish_lookup_error => {
                self.src.check()?;
                Err(Box::new(ReviewLookupError(error)))
            }
            result => result,
        }
    }
    /// Fragment search walks the entire source with its own checkpoint. A
    /// user-stopped unrestricted scan can start it without losing progress.
    pub fn fragment_action(&self) -> Option<&'static str> {
        let point = self.points.get("deep")?;
        if !point.scope.is_default() || !point.limit_reached.is_empty() {
            return None;
        }
        Some(if point.fragment_position.is_some() {
            "继续查找碎片与视频"
        } else {
            "查找碎片与视频"
        })
    }
    pub fn fragments(&mut self) -> Result<()> {
        self.src.verify()?;
        if self
            .points
            .get("deep")
            .is_some_and(|p| !p.scope.is_default())
        {
            return Err(
                "碎片重组需要全范围、全部类型且不限对齐的深扫。请先重置深扫选项并执行扫描。".into(),
            );
        }
        let start = self
            .points
            .get("deep")
            .ok_or("请先执行全部区域深扫")?
            .fragment_position
            .unwrap_or(0);
        if start == 0 {
            let point = self.points.get_mut("deep").unwrap();
            point.fragment_limited = None;
            point.video_missing = None;
            point.video_uncertain = None;
            point.video_conflicting = None;
            point.video_incomplete = None;
            point.video_issues.clear();
            point.fragment_grid = None;
            point.unreadable_blocks = None;
            point.video_coverage.clear();
            point.rebuilds.clear();
        }
        COUNT.store(self.index.rows.len() as u64, Relaxed);
        TOTAL.store(self.src.size, Relaxed);
        POSITION.store(start, Relaxed);
        let result = self.execute_observed(
            "fragments",
            self.whole(),
            start,
            None,
            None,
            &mut ScanStage::Main,
        );
        set_scan_stage(ScanStage::Main);
        self.index.mark_conflicts();
        result?;
        self.src.check()?;
        let p = self.points.get_mut("deep").unwrap();
        p.fragment_position = None;
        Ok(())
    }
    pub fn assess(&mut self) -> Result<()> {
        self.src.verify()?;
        self.index.refresh_budget(false);
        let selected = self.index.rows.iter().filter(|h| h.selected == 1).count();
        TOTAL.store(selected as u64, Relaxed);
        POSITION.store(0, Relaxed);
        COUNT.store(0, Relaxed);
        let mut cmd = command("assess")?;
        cmd.arg(self.src.size.to_string());
        self.src.file.attach(&mut cmd, false)?;
        let mut proc = Process::spawn(cmd.stdin(Stdio::piped()).stdout(Stdio::piped()))?;
        proc.monitor(|p| {
            let mut input = p.input();
            let mut output = p.output();
            for i in 0..self.index.rows.len() {
                let h = &self.index.rows[i];
                if h.selected == 0 {
                    continue;
                }
                running()?;
                self.src.check_hit(h)?;
                if h.encoded.is_empty() {
                    send(&mut input, &(&h.ext, &h.ranges))?
                } else {
                    send(&mut input, &(&h.ext, &h.ranges, &h.encoded))?
                }
                let mut line = String::new();
                read_record(&mut output, &mut line)?;
                let (key, detail): (String, String) = serde_json::from_str(&line)?;
                self.src.check_hit(h)?;
                let cost = self.index.used - h.assessment_detail.len() as u64 + detail.len() as u64;
                if cost > 2048 * MIB || self.index.check_budget(cost, false).is_err() {
                    return Err("检查结果达到内存上限".into());
                }
                self.index.used = cost;
                let h = &mut self.index.rows[i];
                h.assessment = key;
                h.assessment_detail = detail;
                let checked = COUNT.fetch_add(1, Relaxed) + 1;
                POSITION.store(checked, Relaxed);
            }
            Ok(())
        })?;
        proc.finish()?;
        self.src.check()
    }
    pub fn notes(&self) -> String {
        let mut lines = vec![self.src.warning().to_string(), self.notice.clone()];
        let conflicts = self
            .index
            .rows
            .iter()
            .filter(|h| h.conflict_group.is_some())
            .count();
        if conflicts > 0 {
            lines.push(format!("{conflicts} 项候选共用数据区，原内容可能已被覆盖。摘要仅用于核对副本，请逐项预览。"));
        }
        if self.index.stale_replaced != 0 {
            lines.push(format!(
                "{} 项候选的来源抽样已变化，已更新记录并清除原勾选，请重新预览确认。",
                self.index.stale_replaced
            ));
        }
        if let Some(v) = &self.found {
            lines.push(format!(
                "快速扫描与原名核对使用 {} 候选卷 · 起点 {} 字节 · {}",
                v.fs,
                v.base,
                human(v.len)
            ));
        }
        for (mode, p) in &self.points {
            let note = p.note();
            if !note.is_empty() {
                lines.push(format!("{}　{note}", field(&modes(), mode)))
            }
        }
        lines.retain(|s| !s.is_empty());
        lines.join("\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static NEXT: AtomicUsize = AtomicUsize::new(0);
    #[test]
    fn fragment_notes_survive_completion_and_legacy_sessions() {
        let mut point = Point {
            complete: true,
            position: 8192,
            ..Default::default()
        };
        let legacy = serde_json::to_value(&point).unwrap();
        assert!(legacy.get("video_missing").is_none());
        assert!(legacy.get("video_issues").is_none());
        let old: Point = serde_json::from_value(legacy).unwrap();
        assert!(old.fragment_note().is_empty());
        point.video_missing = Some(1);
        point.video_uncertain = Some(1);
        point.video_conflicting = Some(1);
        point.video_incomplete = Some(1);
        point
            .video_issues
            .push((4096, jiyi_core::VideoIssue::ProbeLimit));
        let saved: Point = serde_json::from_value(serde_json::to_value(&point).unwrap()).unwrap();
        saved.validate(8192, "deep").unwrap();
        assert!(saved.note().contains("索引"));
        assert!(saved.note().contains("断点"));
        assert!(saved.note().contains("内容不同"));
        assert!(saved.note().contains("未定位到全部片段"));
        assert!(saved.validate(8192, "quick").is_err());
        assert!(saved.note().contains("4096 字节：帧定位检查量达到上限"));
        for offset in [0, 4096, 4097, 8192] {
            point
                .video_issues
                .push((offset, jiyi_core::VideoIssue::ReadLimit));
            assert!(point.validate(8192, "deep").is_err());
            point.video_issues.pop();
        }
        point.fragment_limited = Some(3);
        assert!(point.validate(8192, "deep").is_err());
    }

    fn temp_source(name: &str, data: &[u8]) -> (PathBuf, Source) {
        let path = std::env::temp_dir().join(format!(
            "jiyi-scan-{}-{}-{name}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::write(&path, data).unwrap();
        let src = Source::open(&path, false, Access::Desktop).unwrap();
        (path, src)
    }
    fn hit(mode: &str, ranges: Vec<(u64, u64)>, encoded: Vec<codec::Part>) -> Hit {
        Hit {
            id: 1,
            name: "a.txt".into(),
            ext: "txt".into(),
            size: 0,
            grade: "B".into(),
            why: "why".into(),
            time: 0,
            mode: mode.into(),
            ranges,
            encoded,
            selected: 0,
            sample: None,
            path_state: String::new(),
            alternates: vec![],
            current: 1,
            chosen: 0,
            assessment: String::new(),
            assessment_detail: String::new(),
            ..Default::default()
        }
    }

    #[test]
    fn import_and_merge_check_growth_before_committing() {
        let (path, src) = temp_source("budget", &[0; 8192]);
        let mut session = Session::new(src);
        let volume = session.whole();
        let mut row = hit("quick", vec![(16, 32)], vec![]);
        row.alternates = vec!["z".repeat(4096); 8];
        let index = &mut session.index;
        index.cap = row.cost() - 1;
        let result = index.add(&session.src, json!(row), Origin::Session, volume, false);
        assert_eq!(result.unwrap_err().to_string(), "memory");
        assert!(index.rows.is_empty() && index.by_range.is_empty());
        assert_eq!((index.used, index.spans, index.present_count), (0, 0, 0));
        index.cap = row.cost() * 2;
        for start in [16, 64] {
            row.ranges = vec![(start, 32)];
            index
                .add(&session.src, json!(row), Origin::Session, volume, false)
                .unwrap();
        }
        assert_eq!(index.used, index.cap);
        row.ranges = vec![(128, 32)];
        let result = index.add(&session.src, json!(row), Origin::Session, volume, false);
        assert_eq!(result.unwrap_err().to_string(), "memory");
        assert_eq!((index.rows.len(), index.present_count), (2, 2));
        let old = index.rows[0].clone();
        index.cap = index.used - 1;
        let before = index.used;
        index.reserve(Some(&old), &old, false).unwrap();
        assert_eq!(
            index.reserve(None, &row, false).unwrap_err().to_string(),
            "batch"
        );
        assert_eq!(index.used, before);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn stale_hit_replaced_without_reusing_old_selection_or_count() {
        let (path, src) = temp_source("stale", &[0; 8192]);
        let mut session = Session::new(src);
        let volume = session.whole();
        let mut row = hit("quick", vec![(256, 64)], vec![]);
        row.sample = Some("0".repeat(64));
        row.selected = 1;
        session
            .index
            .add(&session.src, json!(row), Origin::Session, volume, false)
            .unwrap();
        let mut incoming = json!(row);
        incoming["current"] = json!(false);
        incoming["name"] = json!("new.txt");
        session
            .index
            .add(&session.src, incoming, Origin::Scan("quick"), volume, false)
            .unwrap();
        let updated = session.index.item(1).unwrap();
        assert_eq!(updated.name, "new.txt");
        assert_eq!(
            (updated.id, updated.selected, session.index.present_count),
            (1, 0, 0)
        );
        assert_eq!(session.index.by_range.len(), 1);
        session.src.check_hit(updated).unwrap();
        assert!(session.notes().contains("来源抽样已变化"));
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn checkpoints_enforce_scope_order_and_completion() {
        let point = Point {
            scope: formats::Scope::parse("vcf", "512:3584", "512", 4096).unwrap(),
            position: 3584,
            complete: true,
            batch_start: Some(512),
            regions: vec![(512, 1024), (1024, 2048)],
            restricted: 2,
            ..Point::default()
        };
        point.validate(4096, "deep").unwrap();
        let mut invalid = point.clone();
        for regions in [
            vec![(512, 1024); 2],
            vec![(1536, 2048), (512, 1024)],
            vec![(512, 1200), (1024, 2048)],
        ] {
            invalid.regions = regions;
            assert!(invalid.validate(4096, "deep").is_err());
        }
        let mut invalid = point.clone();
        invalid.position = 2048;
        assert!(invalid.validate(4096, "deep").is_err());
        let mut invalid = point;
        invalid.batch_start = Some(0);
        assert!(invalid.validate(4096, "deep").is_err());
    }

    #[test]
    fn engine_lines_are_bounded_and_require_a_complete_record() {
        let mut line = String::new();
        let mut input = &b"{}\n{"[..];
        assert!(read_record(&mut input, &mut line).unwrap());
        assert!(read_record(&mut input, &mut line).is_err());
        let mut input = io::BufReader::new(io::repeat(b'x'));
        assert_eq!(
            read_record(&mut input, &mut line).unwrap_err().to_string(),
            "引擎记录超长"
        );
    }

    #[test]
    fn present_count_tracks_import_and_name_merges() {
        let (path, src) = temp_source("presence", &[0u8; 8192]);
        let mut session = Session::new(src);
        let volume = session.whole();
        let mut unknown = json!(hit("deep", vec![(100, 50)], vec![]));
        unknown.as_object_mut().unwrap().remove("current");
        session
            .index
            .add(&session.src, unknown, Origin::Session, volume, false)
            .unwrap();
        assert_eq!(session.index.present_count, 0);

        let mut known = hit("quick", vec![(200, 50)], vec![]);
        known.selected = 1;
        session
            .index
            .add(&session.src, json!(known), Origin::Session, volume, false)
            .unwrap();
        assert_eq!(session.index.present_count, 1);
        assert_eq!(session.index.rows[1].selected, 1);

        let mut found = json!(hit("quick", vec![(100, 50)], vec![]));
        found["current"] = json!(true);
        found["path_state"] = json!("full");
        session
            .index
            .add(
                &session.src,
                found.clone(),
                Origin::Scan("deep"),
                volume,
                false,
            )
            .unwrap();
        assert_eq!(session.index.present_count, 2);
        assert_eq!(session.index.rows[0].selected, 0);
        found["current"] = json!(false);
        session
            .index
            .add(&session.src, found, Origin::Scan("deep"), volume, false)
            .unwrap();
        assert_eq!(session.index.present_count, 1);
        assert_eq!(session.index.rows.len(), 2);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn unnamed_live_inode_classifies_only_unresolved_deep_hits() {
        let (path, src) = temp_source("unnamed-live", &[0u8; 8192]);
        let mut session = Session::new(src);
        let volume = session.whole();
        let mut original = hit("deep", vec![(1024, 64)], vec![]);
        original.name = "恢复_000000000400.pdf".into();
        original.current = 0;
        original.selected = 1;
        let mut deleted = original.clone();
        deleted.name = "已删除.pdf".into();
        deleted.path_state = "partial".into();
        deleted.ranges = vec![(2048, 64)];
        for row in [original.clone(), deleted.clone()] {
            session
                .index
                .add(&session.src, json!(row), Origin::Session, volume, false)
                .unwrap();
        }
        let mut inode = json!({
            "current": true, "match_only": true, "name": "inode_91.bin",
            "ranges": [[1024, 64]], "path_state": "unknown", "grade": "C",
            "time": 0, "why": "当前记录"
        });
        for _ in 0..2 {
            session
                .index
                .add(
                    &session.src,
                    inode.clone(),
                    Origin::Scan("quick"),
                    volume,
                    false,
                )
                .unwrap();
        }
        inode["ranges"] = json!([[2048, 64]]);
        inode["name"] = json!("新目录/现存.pdf");
        inode["path_state"] = json!("full");
        session
            .index
            .add(&session.src, inode, Origin::Scan("quick"), volume, false)
            .unwrap();
        assert_eq!(session.index.present_count, 1);

        let mut reopened = Index::default();
        for row in &session.index.rows {
            reopened
                .add(&session.src, json!(row), Origin::Session, volume, false)
                .unwrap();
        }
        assert_eq!(reopened.present_count, 1);
        let found = &reopened.rows[0];
        assert_eq!((found.current, found.selected), (1, 1));
        assert_eq!(found.name, original.name);
        assert_eq!(found.ext, "pdf");
        assert_eq!(found.path_state, "unknown");
        assert_eq!(reopened.rows[1].current, 0);
        assert_eq!(reopened.rows[1].name, deleted.name);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn hit_validation_accepts_raw_and_encoded_ranges() {
        let (path, src) = temp_source("hit", &vec![0u8; 8192]);
        let mut h = hit("quick", vec![(100, 50)], vec![]);
        assert!(h.valid(&src, false).unwrap());
        assert_eq!(h.size, 50);
        assert_eq!(h.path_state, "full");
        assert_eq!(h.ext, "txt");
        // 编码区段大小按逻辑长度计算并保留 encoded。
        let mut h = hit(
            "quick",
            vec![(100, 80)],
            vec![codec::Part(1, 100, 10, 90, 4096, None)],
        );
        h.path_state = "partial".into();
        assert!(h.valid(&src, false).unwrap());
        assert_eq!(h.size, 90);
        assert_eq!(h.mode, "quick");
        assert_eq!(h.encoded.len(), 1);
        // 非快速模式不接受编码区段。
        let mut h = hit(
            "deep",
            vec![(100, 80)],
            vec![codec::Part(1, 100, 10, 90, 4096, None)],
        );
        assert!(h.valid(&src, false).is_err());
        // 越界、重叠、零长度、无效档位与模式。
        for mut h in [
            hit("quick", vec![(9000, 100)], vec![]),
            hit("quick", vec![(100, 100), (150, 100)], vec![]),
            hit("quick", vec![(100, 0)], vec![]),
            hit("quick", vec![(100, 100)], vec![]),
        ] {
            if h.ranges == vec![(100, 100)] {
                h.grade = "Z".into();
            }
            assert!(h.valid(&src, false).is_err());
        }
        let mut h = hit("wps", vec![(100, 100)], vec![]);
        assert!(h.valid(&src, false).is_err());
        // 无效编码计划由 codec::size 拒绝。
        let mut h = hit(
            "quick",
            vec![(100, 50)],
            vec![codec::Part(1, 100, 0, 50, 512, None)],
        );
        assert!(h.valid(&src, false).is_err());
        // 控制字符被清理。
        let mut h = hit("quick", vec![(100, 50)], vec![]);
        h.name = "bad\u{202e}name\n.txt".into();
        h.why = "a\u{202e}b\x1bc".into();
        assert!(h.valid(&src, false).unwrap());
        assert_eq!(h.name, "bad_name_.txt");
        assert_eq!(h.why, "a_b_c");
        assert_eq!(h.ext, "txt");
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn review_progress_excludes_gaps_and_prior_checkpoints() {
        let mut points = BTreeMap::new();
        points.insert(
            "free".into(),
            Point {
                regions: vec![(0, 128), (2000, 2200)],
                reviewed: 1,
                review_cursor: Some(2100),
                ..Default::default()
            },
        );
        points.insert(
            "deep".into(),
            Point {
                regions: vec![(8000, 8200)],
                ..Default::default()
            },
        );
        let mut progress = ReviewProgress::pending(&points);
        assert_eq!((progress.regions, progress.total), (2, 300));
        review_regions(&mut points, |_, start, end, _| {
            progress.cursor = start;
            let resume = (start == 2100).then_some(2150);
            let next = resume.unwrap_or(end);
            progress.advance(next, end);
            progress.advance(start, end);
            progress.finish_segment(resume, end);
            if resume.is_some() {
                assert_eq!((progress.processed, progress.completed), (50, 0));
            }
            Ok((0, resume))
        })
        .unwrap();
        assert_eq!((progress.processed, progress.completed), (300, 2));
        assert_eq!(ReviewProgress::pending(&points).total, 0);
    }

    #[test]
    fn review_regions_autocontinues_until_all_regions_finish() {
        let mut points = BTreeMap::new();
        points.insert(
            "deep".into(),
            Point {
                position: 0,
                complete: false,
                restricted: 2,
                regions: vec![(0, 100), (200, 300)],
                ..Default::default()
            },
        );
        let mut calls = Vec::new();
        review_regions(&mut points, |mode, start, end, _| {
            calls.push((mode.to_string(), start, end));
            if start == 0 {
                Ok((1, Some(50)))
            } else if start == 50 {
                Ok((2, None))
            } else {
                Ok((3, None))
            }
        })
        .unwrap();
        assert_eq!(
            calls,
            vec![
                ("deep".into(), 0, 100),
                ("deep".into(), 50, 100),
                ("deep".into(), 200, 300)
            ]
        );
        let p = &points["deep"];
        assert_eq!(p.reviewed, 2);
        assert!(p.review_cursor.is_none());
        assert_eq!(p.review_limited, 6);
        // 游标没有前进时必须拒绝，避免死循环。
        points.insert(
            "deep".into(),
            Point {
                regions: vec![(0, 100)],
                restricted: 1,
                ..Default::default()
            },
        );
        let mut count = 0;
        let e = review_regions(&mut points, |_, start, _, _| {
            count += 1;
            Ok((0, Some(start)))
        })
        .unwrap_err();
        assert!(e.to_string().contains("无效区域断点"));
        assert_eq!(count, 1);
    }

    #[test]
    fn choose_updates_name_and_lookup_target_skips_encoded() {
        let (path, src) = temp_source("choose", &vec![0u8; 8192]);
        let mut h = hit("quick", vec![(100, 50)], vec![]);
        h.alternates = vec!["old.doc".into(), "older.pdf".into()];
        h.assessment = "review".into();
        h.assessment_detail = "detail".into();
        h.choose(1).unwrap();
        assert_eq!(h.name, "older.pdf");
        assert_eq!(h.ext, "pdf");
        assert_eq!(h.chosen, 1);
        assert!(h.assessment.is_empty());
        assert!(h.assessment_detail.is_empty());
        assert!(h.choose(2).is_err());
        // lookup_target：仅原始区段落在卷范围内才返回相对起点。
        let v = Volume {
            part: 0,
            base: 64,
            len: 100,
            free: false,
        };
        assert_eq!(h.lookup_target(v), Some((36, 50)));
        assert_eq!(h.lookup_target(Volume { len: 85, ..v }), None);
        assert_eq!(h.lookup_target(Volume { len: u64::MAX, ..v }), None);
        h.encoded = vec![codec::Part(1, 50, 0, 50, 4096, None)];
        assert_eq!(h.lookup_target(v), None);
        h.encoded.clear();
        let outside = Volume {
            part: 0,
            base: 0,
            len: 50,
            free: false,
        };
        assert_eq!(h.lookup_target(outside), None);
        // cost 随编码、名称与备选名增长。
        let base = h.cost();
        h.alternates.push("extra".into());
        assert!(h.cost() > base);
        h.encoded = vec![codec::Part(1, 50, 0, 50, 4096, None)];
        assert!(h.cost() > base);
        // 校验后保持有效。
        assert!(h.valid(&src, false).is_ok());
        let _ = std::fs::remove_file(path);
    }
}
