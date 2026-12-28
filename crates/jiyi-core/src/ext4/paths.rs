use super::*;

#[derive(Clone)]
struct Link {
    parent: usize,
    name: Vec<u8>,
    seq: Option<Tx>,
    direct: bool,
    active: bool,
    directory: bool,
}

impl Link {
    fn rank(&self) -> (u8, Option<Tx>) {
        // Never let slack belonging to an older incarnation of a live inode
        // override its current name. For deleted objects prefer a journaled
        // entry from before unlink over an unsequenced remnant.
        let rank = match (self.direct, self.seq) {
            (true, None) if self.active => 5,
            (true, Some(_)) => 4,
            (true, None) => 3,
            (false, None) => 2,
            (false, Some(_)) => 1,
        };
        (rank, self.seq)
    }
}

#[derive(Default)]
pub(super) struct DirectoryIndex {
    links: HashMap<usize, Vec<Link>>,
    parents: HashMap<usize, usize>,
    count: usize,
    // Isolate verified snapshots from the live tree used by Trash and WPS.
    history: BTreeMap<(usize, Tx), Vec<Link>>,
    owners: BTreeMap<(usize, Tx), usize>,
    historical_count: usize,
    name_bytes: usize,
}

pub(super) struct PathInfo {
    pub path: String,
    raw: Vec<u8>,
    pub raw_names: BTreeMap<String, String>,
    pub state: &'static str,
    pub proof: String,
    pub alternates: Vec<String>,
}

// The same basename can occur in many users' trash directories, and
// different on-disk names may have the same decoded display text.
pub(super) struct Sidecar {
    live: bool,
    pub residual: bool,
    record: trash::Record,
}

#[derive(Default)]
pub(super) struct Trash {
    mappings: HashMap<Vec<u8>, Option<Sidecar>>,
    pub descriptions: HashMap<usize, String>,
}

impl PathInfo {
    pub fn apply_trash<'a>(&mut self, trash: &'a Trash, active: bool) -> Option<&'a Sidecar> {
        if self.state != "full" {
            return None;
        }
        let (base, rest) = trash_entry(&self.raw, b"files")?;
        let first = rest.split(|&b| b == b'/').next().unwrap_or_default();
        let key = [base, b"/files/", first].concat();
        let sidecar = trash.mappings.get(&key)?.as_ref()?;
        if sidecar.live != active {
            return None;
        }
        let record = &sidecar.record;
        let raw = [record.raw.as_slice(), &rest[first.len()..]].concat();
        let path = formats::display_path(&raw, Default::default());
        if path.len() > 4096 || path == self.path {
            return None;
        }
        self.alternates.retain(|s| s != &path && s != &self.path);
        if self.alternates.len() >= 16 {
            self.alternates.pop();
        }
        self.alternates
            .insert(0, std::mem::replace(&mut self.path, path));
        self.raw_names
            .retain(|name, _| self.alternates.contains(name));
        if raw != self.path.as_bytes() {
            self.raw_names
                .insert(self.path.clone(), formats::raw_hex(&raw));
        }
        self.raw = raw;
        self.proof.push_str(" · 回收站记录中的删除前位置");
        if let Some(date) = &record.deleted {
            self.proof.push_str(" · 移入时间：");
            self.proof.push_str(date);
        }
        if sidecar.residual {
            self.proof.push_str(" · 回收站记录来自残留块，原名待核对");
        }
        Some(sidecar)
    }
}

fn trash_entry<'a>(path: &'a [u8], subdir: &[u8]) -> Option<(&'a [u8], &'a [u8])> {
    let uid = |s: &[u8]| !s.is_empty() && s.iter().all(u8::is_ascii_digit);
    for i in memchr::memchr_iter(b'/', path) {
        let Some(rest) = path[i + 1..]
            .strip_prefix(subdir)
            .and_then(|r| r.strip_prefix(b"/"))
        else {
            continue;
        };
        let base = &path[..i];
        let mut parts = base.rsplit(|&b| b == b'/');
        let name = parts.next()?;
        if name == b"Trash"
            || name.strip_prefix(b".Trash-").is_some_and(uid)
            || uid(name) && parts.next() == Some(&b".Trash"[..])
        {
            return Some((base, rest));
        }
    }
    None
}

// A targeted name lookup normally excludes the small sidecar from its
// results. Read its own inode independently, checking allocation first.
fn read_trash(fs: &Fs, id: usize, live: bool, hit: Option<&Candidate>) -> Result<Option<Sidecar>> {
    let Some(node) = fs.inode(id) else {
        return Ok(None);
    };
    if !fs.valid_inode(id, &node)
        || u16le(&node, 0) & 0xf000 != 0x8000
        || le(&node, 4) > trash::MAX_SIZE
        || le(&node, 108) != 0
        || !live && (le(&node, 20) == 0 || u16le(&node, 26) != 0)
    {
        return Ok(None);
    }
    let mut residual = false;
    let ranges = if let Some(hit) = hit {
        residual = hit.residual;
        hit.ranges.clone()
    } else if let Some(ranges) = fs.ranges(&node) {
        ranges
    } else if !live && le(&node, 4) == 0 {
        let Some((at, span)) = fs.leftover(&node) else {
            return Ok(None);
        };
        residual = true;
        vec![(at, span.min(trash::MAX_SIZE))]
    } else {
        return Ok(None);
    };
    if ranges.iter().map(|r| r.1).sum::<usize>() > trash::MAX_SIZE
        || !fs.data_matches(&ranges, live)?
    {
        return Ok(None);
    }
    let mut data = Vec::new();
    for (at, n) in ranges {
        data.extend(fs.src.read(at, n)?);
    }
    let record = if residual {
        trash::carve(&data)
    } else {
        trash::parse(&data)
    };
    Ok(record.map(|record| Sidecar {
        live,
        residual,
        record,
    }))
}

impl DirectoryIndex {
    pub fn has_parent(&self, id: usize) -> bool {
        self.parents.contains_key(&id)
    }

    pub fn checksum(&self, b: &[u8], id: usize, fs: &Fs, generation: usize) -> bool {
        let Some(seed) = fs.seed else { return true };
        let tail = b.len() - 12;
        if b[tail..tail + 8] != [0, 0, 0, 0, 12, 0, 0, 222] {
            return false;
        }
        let seed = crc32c(
            crc32c(seed, &(id as u32).to_le_bytes()),
            &(generation as u32).to_le_bytes(),
        );
        crc32c(seed, &b[..tail]) == le(b, tail + 8) as u32
    }

    pub fn check_owner(&self, b: &[u8], id: usize, fs: &Fs, generation: usize) -> bool {
        let parent = le(b, 12);
        le(b, 0) == id
            && b[4..9] == [12, 0, 1, 2, b'.']
            && b[18..22] == [2, 2, b'.', b'.']
            && (parent == 2 || (11..=fs.ipg * fs.groups.len()).contains(&parent))
            && u16le(b, 16) >= 12
            && u16le(b, 16) <= fs.bs - 12
            && self.checksum(b, id, fs, generation)
    }

    pub fn add_block(
        &mut self,
        b: &[u8],
        parent: usize,
        seq: Option<Tx>,
        fs: &Fs,
    ) -> io::Result<()> {
        // Include the work of scanning slack, even when it yields no names.
        fs.src.budget.probes(b.len().div_ceil(16))?;
        let snapshot = seq.filter(|tx| tx.verified && fs.seed.is_some());
        if le(b, 0) == parent && b[4..9] == [12, 0, 1, 2, b'.'] && b[18..22] == [2, 2, b'.', b'.'] {
            if seq.is_none() {
                self.parents.insert(parent, le(b, 12));
            } else {
                if let Some(tx) = snapshot {
                    self.owners
                        .entry((parent, tx))
                        .and_modify(|p| {
                            if *p != le(b, 12) {
                                *p = 0;
                            }
                        })
                        .or_insert(le(b, 12));
                }
            }
        }
        // Parse the actual record chain and search only its padding for
        // displaced entries. A record spanning its enclosing boundary is invalid.
        let mut next = 0;
        let mut i = 0;
        while i + 8 <= b.len() && self.count < 2_000_000 {
            let direct = i == next;
            let size = u16le(b, i + 4);
            let len = b[i + 6] as usize;
            let id = le(b, i);
            let end = i + size;
            let limit = if direct { b.len() } else { next };
            if size < 8 + len || !size.is_multiple_of(4) || end > limit {
                if direct {
                    break;
                }
                i += 4;
                continue;
            }
            if direct {
                next = end;
            }
            let kind = b[i + 7];
            let raw = &b[i + 8..i + 8 + len];
            let stride = (8 + len).next_multiple_of(4);
            i += if direct { stride } else { 4 };
            if id < 11
                || id > fs.ipg * fs.groups.len()
                || len == 0
                || kind > 2
                || raw.contains(&0)
                || raw.contains(&b'/')
                || raw == b"."
                || raw == b".."
            {
                continue;
            }
            if self.name_bytes + 2 * (len + std::mem::size_of::<Link>()) > 192 * MIB {
                return Err(io::Error::other("ext4 目录名索引达到内存上限"));
            }
            let active = fs.live(id)?;
            let item = Link {
                parent,
                name: raw.to_vec(),
                seq,
                direct,
                active,
                directory: kind == 2,
            };
            if let Some(tx) = snapshot {
                if direct && (kind == 2 || !active) && self.historical_count < 250_000 {
                    let entries = self.history.entry((id, tx)).or_default();
                    if entries.len() < 16
                        && !entries
                            .iter()
                            .any(|old| old.parent == parent && old.name == item.name)
                    {
                        self.name_bytes += len + std::mem::size_of::<Link>();
                        entries.push(item.clone());
                        self.historical_count += 1;
                    }
                }
            }
            if active && (!direct || seq.is_some() || !fs.live(parent)?) {
                continue;
            }
            let links = self.links.entry(id).or_default();
            if let Some(existing) = links
                .iter_mut()
                .find(|l| l.parent == parent && l.name == item.name)
            {
                if existing.rank() < item.rank() {
                    *existing = item;
                }
            } else if links.len() < 16 {
                self.name_bytes += len + std::mem::size_of::<Link>();
                self.count += 1;
                links.push(item);
            } else {
                continue;
            }
            links.sort_by_key(|l| std::cmp::Reverse(l.rank()));
        }
        Ok(())
    }

    pub fn find_orphans(
        &mut self,
        fs: &Fs,
        journal: &Copies,
        missing: &mut HashMap<usize, usize>,
        manual: bool,
    ) -> Result<()> {
        // Directory copies can survive in committed transactions even when
        // neither the current nor a logged directory inode points to them.
        for (&block, copies) in journal {
            if missing.is_empty() {
                break;
            }
            if fs.allocated(block)? {
                continue;
            }
            for &(seq, pos) in copies {
                fs.src.budget.directory(fs.bs)?;
                let data = fs.src.read(pos, fs.bs)?;
                let id = le(&data, 0);
                if let Some(&generation) = missing.get(&id) {
                    if self.check_owner(&data, id, fs, generation) {
                        self.add_block(&data, id, Some(seq), fs)?;
                    }
                }
            }
        }
        if !manual {
            return Ok(());
        }
        // Only the explicit name search pays for a pass over free space.
        let mut block = fs.first;
        let mut report = 0;
        while block < fs.total && !missing.is_empty() {
            if block >= report {
                fs.src
                    .emit(json!({"position":fs.src.size/2+block*fs.bs/2}))?;
                report = block + 8 * MIB / fs.bs;
            }
            if fs.allocated(block)? {
                block += 1;
                continue;
            }
            let start = block;
            while block < fs.total && block - start < MIB / fs.bs && !fs.allocated(block)? {
                block += 1;
            }
            let chunk = fs.src.read_data(start * fs.bs, (block - start) * fs.bs)?;
            for b in chunk.chunks_exact(fs.bs) {
                if b[4..9] != [12, 0, 1, 2, b'.'] {
                    continue;
                }
                let id = le(b, 0);
                if let Some(&generation) = missing.get(&id) {
                    if self.check_owner(b, id, fs, generation) {
                        self.add_block(b, id, None, fs)?;
                        missing.remove(&id);
                    }
                }
            }
        }
        Ok(())
    }

    pub fn logged_files(&self) -> impl Iterator<Item = (usize, Tx)> + '_ {
        self.history.iter().rev().filter_map(|(&(id, tx), links)| {
            (!links[0].active && !links[0].directory).then_some((id, tx))
        })
    }

    pub fn resolve(&self, id: usize) -> PathInfo {
        self.resolve_at(id, None)
    }

    pub fn resolve_at(&self, id: usize, required: Option<Tx>) -> PathInfo {
        let mut info = PathInfo {
            path: format!("inode_{id}.bin"),
            raw: Vec::new(),
            state: "unknown",
            proof: String::new(),
            alternates: vec![],
            raw_names: BTreeMap::new(),
        };
        let links = self.links.get(&id).map_or(&[][..], Vec::as_slice);
        let tx = required.or_else(|| links.first().and_then(|l| l.seq));
        if let Some(tx) = tx {
            if let Some(entries) = self.history.get(&(id, tx)) {
                for link in entries {
                    self.trace(id, link, Some(tx), &mut info);
                }
            }
        }
        for link in links {
            if required.is_none() || (link.direct && link.seq == required) {
                self.trace(id, link, None, &mut info);
            }
        }
        info
    }

    fn trace(&self, id: usize, link: &Link, tx: Option<Tx>, info: &mut PathInfo) {
        let mut parts = vec![link.name.as_slice()];
        let mut at = link.parent;
        let mut seen = HashSet::from([id]);
        let mut historical = false;
        let mut fallback = false;
        while at != 2 && parts.len() <= 64 && seen.insert(at) {
            // Both directions must agree. A moved directory's current '..'
            // cannot identify its parent at an earlier transaction.
            let old = tx.and_then(|t| {
                let owner = self.owners.get(&(at, t))?;
                self.history
                    .get(&(at, t))?
                    .iter()
                    .find(|l| l.directory && l.parent == *owner)
            });
            let next = if let Some(old) = old {
                historical = true;
                old
            } else {
                let parent = tx
                    .and_then(|t| self.owners.get(&(at, t)))
                    .or_else(|| self.parents.get(&at));
                let Some(next) = self.links.get(&at).and_then(|options| {
                    options.iter().find(|l| {
                        parent.is_none_or(|p| l.parent == *p)
                            && tx.is_none_or(|t| l.seq.is_none_or(|s| s == t))
                    })
                }) else {
                    break;
                };
                fallback |= link.seq.is_some();
                next
            };
            parts.push(&next.name);
            at = next.parent;
        }
        parts.reverse();
        let raw = parts.join(&b'/');
        let path = formats::display_path(&raw, formats::NameEncoding::Auto);
        if path.len() > 4096 {
            return;
        }
        let complete = at == 2;
        if info.state == "unknown" || (complete && info.state != "full") {
            info.alternates.clear();
            info.raw_names.clear();
            if raw != path.as_bytes() {
                info.raw_names.insert(path.clone(), formats::raw_hex(&raw));
            }
            info.raw = raw;
            info.path = path;
            info.state = if complete { "full" } else { "partial" };
            info.proof = if let Some(seq) = link.seq {
                format!("JBD2 目录事务 {seq}")
            } else if link.active {
                "当前目录项".to_owned()
            } else {
                "目录项残留".to_owned()
            };
            if historical {
                info.proof.push_str("，同事务历史目录双向匹配");
            }
            if fallback {
                info.proof.push_str("，部分上级名称取自其他记录，需核对");
            }
            if !complete {
                info.proof.push_str("，上级目录缺失");
            }
        } else if complete == (info.state == "full")
            && path != info.path
            && info.alternates.len() < 16
            && !info.alternates.contains(&path)
        {
            if raw != path.as_bytes() {
                info.raw_names.insert(path.clone(), formats::raw_hex(&raw));
            }
            info.alternates.push(path);
        }
    }

    pub fn wps_backups(
        &self,
        fs: &Fs,
        hits: &mut BTreeMap<usize, Candidate>,
    ) -> Result<HashMap<usize, usize>> {
        let mut found = HashMap::new();
        let mut roots = HashSet::new();
        for (&id, links) in &self.links {
            if links[0].name == b"backup"
                && links[0].direct
                && links[0].seq.is_none()
                && links[0].active
            {
                let info = self.resolve(id);
                if info.state == "full"
                    && format!("/{}", info.path)
                        .ends_with("/.local/share/Kingsoft/office6/data/backup")
                {
                    roots.insert(id);
                }
            }
        }
        if roots.is_empty() {
            return Ok(found);
        }
        for (&id, links) in &self.links {
            let file = &links[0];
            if !file.active || !file.direct || file.seq.is_some() || file.name.starts_with(b"~$") {
                continue;
            }
            let mut parent = file.parent;
            for _ in 0..24 {
                if roots.contains(&parent) || parent == 2 {
                    break;
                }
                let Some(link) = self.links.get(&parent).and_then(|ls| ls.first()) else {
                    break;
                };
                if !link.direct || link.seq.is_some() || !link.active {
                    break;
                }
                parent = link.parent;
            }
            if !roots.contains(&parent) {
                continue;
            }
            let info = self.resolve(id);
            if info.state != "full"
                || !format!("/{}", info.path)
                    .contains("/.local/share/Kingsoft/office6/data/backup/")
            {
                continue;
            }
            let Some(node) = fs.inode(id) else {
                continue;
            };
            if !fs.valid_inode(id, &node) || u16le(&node, 0) & 0xf000 != 0x8000 {
                continue;
            }
            let Some(ranges) = fs.ranges(&node) else {
                continue;
            };
            if !fs.data_matches(&ranges, true)? {
                continue;
            }
            if hits.len() >= MAX_HITS {
                return Err("候选数量超过本版上限".into());
            }
            found.insert(id, le(&node, 16));
            hits.insert(
                id,
                Candidate {
                    id,
                    ranges,
                    evidence: "WPS 本地备份目录中的现存副本".to_owned(),
                    deleted: 0,
                    residual: false,
                    journal_only: None,
                },
            );
        }
        Ok(found)
    }

    pub fn trash(
        &self,
        fs: &Fs,
        hits: &mut BTreeMap<usize, Candidate>,
        include_files: bool,
    ) -> Result<Trash> {
        let mut trash = Trash::default();
        let mut used = 0;
        for (&id, links) in &self.links {
            if !links.iter().any(|l| l.name.ends_with(b".trashinfo")) {
                continue;
            }
            let info = self.resolve(id);
            if !info.raw.ends_with(b".trashinfo") {
                continue;
            }
            let Some(sidecar) = read_trash(fs, id, links[0].active, hits.get(&id))? else {
                continue;
            };
            let record = &sidecar.record;
            used += 256 + info.raw.len() + record.raw.len() + 2 * record.path.len();
            if used > 32 * MIB {
                return Err("回收站记录达到内存上限".into());
            }
            trash.descriptions.insert(id, record.description());
            if info.state != "full" {
                continue;
            }
            let Some((base, name)) = trash_entry(&info.raw, b"info") else {
                continue;
            };
            let Some(stem) = name.strip_suffix(b".trashinfo") else {
                continue;
            };
            if stem.contains(&b'/') || stem.is_empty() {
                continue;
            }
            let key = [base, b"/files/", stem].concat();
            // Conflicting histories for a reused name have no reliable winner.
            trash
                .mappings
                .entry(key)
                .and_modify(|old| *old = None)
                .or_insert(Some(sidecar));
        }
        if trash.mappings.is_empty() || !include_files {
            return Ok(trash);
        }
        // Include still allocated trash items in quick scan only if their
        // specific trash entry (including a trashed parent folder) is known.
        let mut dirs = HashSet::new();
        for (&id, links) in &self.links {
            if links.iter().any(|l| l.name == b"files")
                && trash_entry(&[self.resolve(id).raw.as_slice(), b"/x"].concat(), b"files")
                    .is_some()
            {
                dirs.insert(id);
            }
        }
        for (&id, links) in &self.links {
            if !links[0].active || hits.contains_key(&id) {
                continue;
            }
            let mut at = links[0].parent;
            let mut depth = 0;
            while at != 2 && depth < 64 && !dirs.contains(&at) {
                let Some(next) = self.links.get(&at) else {
                    break;
                };
                at = next[0].parent;
                depth += 1;
            }
            if !dirs.contains(&at) || self.resolve(id).apply_trash(&trash, true).is_none() {
                continue;
            }
            let Some(node) = fs.inode(id) else { continue };
            if !fs.valid_inode(id, &node) || u16le(&node, 0) & 0xf000 != 0x8000 {
                continue;
            }
            if let Some(ranges) = fs.ranges(&node) {
                if !fs.data_matches(&ranges, true)? {
                    continue;
                }
                hits.insert(
                    id,
                    Candidate {
                        id,
                        ranges,
                        evidence: String::new(),
                        deleted: 0,
                        residual: false,
                        journal_only: None,
                    },
                );
                if hits.len() > MAX_HITS {
                    return Err("候选数量超过本版上限".into());
                }
            }
        }
        Ok(trash)
    }
}
