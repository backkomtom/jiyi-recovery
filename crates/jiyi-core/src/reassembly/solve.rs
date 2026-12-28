//! Join verified runs into whole files.
//!
//! 1. Extend every run record by record, then drop runs that a longer run at
//!    another place already explains completely.
//! 2. Find the paths from the header to the index (or last record) that need
//!    the fewest cuts.
//! 3. Bracket each cut between two verified headers and remove positions that
//!    contradict the allocation unit, another file's verified blocks, or the
//!    syntax of the payload.
//!    A cut only counts as certain if headers and allocation units leave a single
//!    position. Otherwise a whole fragment without any header could be missing
//!    in between, however plausible the remaining bytes look.
//! 4. Compare the bytes of whatever remains. Placements with equal content are
//!    one result. Different content is never merged and never called certain.
use super::catalog::{Claims, Entry, Run};
use super::occupancy::{Bound, Layout};
use super::records::{Records, Walk};
use super::volume::Region;
use super::*;
use std::collections::HashMap;
use std::rc::Rc;

/// Distinct results offered for one header.
pub(crate) const MAX_VARIANTS: usize = 8;
const MAX_NODES: usize = 20_000;
const MAX_CUTS: usize = 16_384;

/// The end of the file: an index known to lie at logical `start`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Goal {
    pub start: usize,
    pub size: usize,
    pub shift: isize,
}

pub(crate) struct Task<'a> {
    pub base: usize,
    /// Logical bytes that are known to follow the header contiguously.
    pub head: usize,
    /// Size without a trailing index. Only used if `goals` is empty.
    pub size: usize,
    pub goals: Vec<Goal>,
    pub entry: &'a Entry,
    pub id: u32,
    pub claims: &'a Claims,
    pub region: Option<Region>,
    /// Limits derived from other files on the same source.
    pub bounds: &'a [Bound],
}

pub(crate) struct Variant {
    pub pieces: Vec<Piece>,
    pub size: usize,
    /// Logical spans in which the exact cut could not be established.
    pub uncertain: Vec<Span>,
    /// A run rests on a single record.
    pub weak: bool,
    /// A cut was placed with the help of neighbouring files.
    pub shared: bool,
}

pub(crate) enum Solution {
    Variants(Vec<Variant>),
    /// Verified and total record bytes when no complete path exists.
    Incomplete(usize, usize),
    TooMany,
    TooManyRuns,
}

#[derive(Clone, Debug)]
struct Node {
    run: Run,
    reach: usize,
    until: usize,
    first: usize,
    goal: Option<usize>,
    weak: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Cuts {
    /// One position per distinct content, most aligned first.
    at: Vec<usize>,
    /// Where the cut could lie, unless there is only one position.
    open: Option<Span>,
    /// More distinct contents than can be listed. `at` holds one guess.
    many: bool,
    shared: bool,
}

/// Complete paths and the size of the file each of them describes.
type Ends = Vec<(Rc<Step>, usize)>;

#[derive(Default)]
struct Bracket {
    cuts: Vec<usize>,
    open: Option<Span>,
    /// The range is too long to examine and `cuts` only holds its limits.
    coarse: bool,
}

struct Step {
    parent: Option<Rc<Step>>,
    cut: usize,
    shift: isize,
    uncertain: Option<Span>,
    weak: bool,
    shared: bool,
}

impl Step {
    fn chain(self: &Rc<Self>) -> Vec<Rc<Self>> {
        let mut steps = vec![self.clone()];
        while let Some(parent) = steps.last().and_then(|s| s.parent.clone()) {
            steps.push(parent);
        }
        steps.reverse();
        steps
    }
}

impl Drop for Step {
    // Unlink iteratively. Thousands of steps must not recurse on the stack.
    fn drop(&mut self) {
        let mut next = self.parent.take();
        while let Some(step) = next {
            next = Rc::try_unwrap(step).ok().and_then(|mut s| s.parent.take());
        }
    }
}

struct Solver<'a, 'b, 'r> {
    task: &'a Task<'a>,
    reader: &'b mut Reader<'r>,
    work: &'b mut usize,
    records: &'a Records,
    escaped: bool,
    /// Place every open cut as early as possible. Limits between neighbouring
    /// runs are differences, so these positions never overlap each other.
    earliest: bool,
    memo: HashMap<(usize, usize), Option<Cuts>>,
}

fn alignment(cut: usize) -> u32 {
    cut.trailing_zeros()
}

/// NAL payloads escape 00 00 00, 00 00 01 and 00 00 02.
fn payload(block: &[u8]) -> bool {
    !implausible(block)
        && !memchr::memmem::find_iter(block, &[0, 0])
            .any(|p| block.get(p + 2).is_some_and(|&b| b < 3))
}

impl Solver<'_, '_, '_> {
    fn walk(&mut self, shift: isize, record: usize) -> Option<Walk> {
        self.records
            .walk(self.reader, &[(0, shift)], record, self.work)
    }

    // Verify outwards from what is known. A record is included only if all its
    // headers match, so the run ends at the first contradiction.
    fn extend(&mut self, mut run: Run, goal: Option<usize>, weak: bool) -> Option<Node> {
        let count = self.records.len();
        while run.hi < count && self.walk(run.shift, run.hi)?.ok {
            run.hi += 1;
        }
        while run.lo > 0 && self.walk(run.shift, run.lo - 1)?.ok {
            run.lo -= 1;
        }
        let (mut reach, mut until) = (self.task.head, self.task.head);
        if run.hi > run.lo {
            let last = self.walk(run.shift, run.hi - 1)?;
            (reach, until) = (last.proven, last.until);
        }
        let end = goal.map_or(self.task.size, |g| self.task.goals[g].start);
        Some(Node {
            first: self.records.spans().get(run.lo).map_or(end, |s| s.0),
            weak: weak && run.hi - run.lo < 2,
            run,
            reach,
            until,
            goal,
        })
    }

    // Some encoders pad slices with zeros. Their payload can't be told apart
    // from unrelated zero-filled blocks, so don't use that argument for them.
    fn padding_free(&mut self) -> Option<bool> {
        let mut seen = 0;
        for run in self.task.entry.runs.iter().filter(|r| r.hi - r.lo > 2) {
            for i in run.lo..(run.lo + 32).min(run.hi - 1) {
                let (pos, len) = self.records.spans()[i];
                let mut last = [0];
                if fetch(self.reader, &[(0, run.shift)], pos + len - 1, &mut last)? && last == [0] {
                    return Some(false);
                }
                seen += 1;
            }
            if seen >= 256 {
                break;
            }
        }
        Some(true)
    }

    fn nodes(&mut self, singles: bool) -> Option<Vec<Node>> {
        let count = self.records.len();
        let start = Run {
            lo: 0,
            hi: 0,
            shift: self.task.base as isize,
        };
        let mut nodes = vec![self.extend(start, None, false)?];
        nodes[0].first = 0;
        for i in 0..self.task.goals.len() {
            let run = Run {
                lo: count,
                hi: count,
                shift: self.task.goals[i].shift,
            };
            nodes.push(self.extend(run, Some(i), false)?);
        }
        let fixed = nodes.len();
        for &run in &self.task.entry.runs {
            let known =
                |n: &Node| n.run.shift == run.shift && n.run.lo <= run.lo && n.run.hi >= run.hi;
            if (run.hi - run.lo < 2 && !singles) || nodes.iter().rev().take(64).any(known) {
                continue;
            }
            if nodes.len() > MAX_NODES {
                break;
            }
            let node = self.extend(run, None, true)?;
            nodes.push(node);
        }
        // A run whose records all belong to one longer run would add cuts
        // without adding evidence. With several possible ends, an end can't
        // rule out the pieces that another end depends on.
        let limit = if fixed <= 2 { fixed } else { 1 };
        let mut order: Vec<_> = (0..nodes.len())
            .filter(|&i| i < limit || i >= fixed)
            .collect();
        order.sort_unstable_by_key(|&i| (nodes[i].run.lo, std::cmp::Reverse(nodes[i].run.hi)));
        let mut keep = vec![true; nodes.len()];
        let mut widest: Option<Run> = None;
        let mut seen = std::collections::HashSet::new();
        for i in order {
            let run = nodes[i].run;
            let covered = widest.is_some_and(|w| w.hi >= run.hi && w.hi - w.lo > run.hi - run.lo);
            let repeated = !seen.insert((run.shift, run.lo, run.hi));
            keep[i] = i < fixed || !(covered || repeated);
            if widest.is_none_or(|w| run.hi > w.hi) {
                widest = Some(run);
            }
        }
        let mut keep = keep.into_iter();
        nodes.retain(|_| keep.next().unwrap_or(false));
        nodes[1..].sort_by_key(|n| (n.goal.is_some(), n.run.lo, n.run.hi));
        Some(nodes)
    }

    fn follows(&self, a: &Node, b: &Node) -> bool {
        a.goal.is_none()
            && a.run.shift != b.run.shift
            && b.run.lo <= a.run.hi + 1
            && (b.run.hi > a.run.hi || b.goal.is_some())
            && (b.run.lo > a.run.lo || a.first == 0)
    }

    // Distance in cuts from the header (forward) or to an end (backward).
    fn distances(&self, nodes: &[Node]) -> (Vec<usize>, Vec<usize>) {
        let far = usize::MAX / 4;
        let mut from = vec![far; nodes.len()];
        from[0] = 0;
        for j in 1..nodes.len() {
            for i in 0..j {
                if from[i] + 1 < from[j] && self.follows(&nodes[i], &nodes[j]) {
                    from[j] = from[i] + 1;
                }
            }
        }
        let count = self.records.len();
        let mut to: Vec<_> = nodes
            .iter()
            .map(|n| {
                let done = n.goal.is_some() || self.task.goals.is_empty() && n.run.hi == count;
                if done {
                    0
                } else {
                    far
                }
            })
            .collect();
        for i in (0..nodes.len()).rev() {
            for j in i + 1..nodes.len() {
                if to[j] + 1 < to[i] && self.follows(&nodes[i], &nodes[j]) {
                    to[i] = to[j] + 1;
                }
            }
        }
        (from, to)
    }

    // May this block continue a run beyond its last verified header?
    fn usable(&mut self, block: usize, shift: isize, coded: &Span) -> Option<bool> {
        let Some(at) = block.checked_add_signed(shift) else {
            return Some(false);
        };
        if at + BLOCK > self.reader.size() {
            return Some(false);
        }
        if self
            .task
            .claims
            .foreign(at, at + BLOCK, self.task.id, shift)
        {
            return Some(false);
        }
        if !self.escaped || block < coded.0 || block + BLOCK > coded.1 {
            return Some(true);
        }
        *self.work = self.work.checked_sub(BLOCK / 16)?;
        Some(payload(self.reader.read(at, BLOCK)?))
    }

    fn equal(&mut self, from: usize, to: usize, a: isize, b: isize) -> Option<bool> {
        let mut pos = from;
        while pos < to {
            let n = MIB.min(to - pos);
            let (Some(x), Some(y)) = (pos.checked_add_signed(a), pos.checked_add_signed(b)) else {
                return Some(false);
            };
            if x.max(y) + n > self.reader.size() {
                return Some(false);
            }
            let n = if n > LINE { n } else { n.min(LINE) };
            let left = self.reader.read(x, n)?.to_vec();
            if self.reader.read(y, n)? != left {
                return Some(false);
            }
            pos += n;
        }
        Some(true)
    }

    // Writers often place files back to back, so a run ending right at another
    // header is the likelier guess. This orders results but proves nothing.
    fn meets(&self, cut: usize, shift: isize) -> bool {
        cut.checked_add_signed(shift)
            .is_some_and(|p| self.task.claims.heads.binary_search(&p).is_ok())
    }

    fn aligned(&self, cut: usize, a: isize, b: isize) -> bool {
        self.task.region.is_none_or(|r| {
            [a, b].iter().all(|&shift| {
                cut.checked_add_signed(shift)
                    .is_some_and(|p| (p + r.unit - r.phase).is_multiple_of(r.unit))
            })
        })
    }

    // Every position this pair of runs allows on its own.
    fn bracket(&mut self, a: &Node, b: &Node) -> Option<Bracket> {
        let (from, to) = (a.run.shift, b.run.shift);
        let (mut low, mut until) = (a.reach, a.until);
        if b.run.lo < a.run.hi {
            (low, until) = (self.task.head, self.task.head);
            if b.run.lo > 0 {
                let walk = self.walk(from, b.run.lo - 1)?;
                (low, until) = (walk.proven, walk.until);
            }
        }
        let high = match b.goal {
            Some(g) if b.run.lo >= self.records.len() || a.run.hi >= self.records.len() => {
                self.task.goals[g].start
            }
            _ if b.run.lo >= a.run.hi => b.first,
            _ => self.records.spans()[a.run.hi].0,
        };
        let first = low.next_multiple_of(BLOCK);
        let last = high / BLOCK * BLOCK;
        if first > last {
            return Some(Bracket::default());
        }
        if (last - first) / BLOCK > MAX_CUTS {
            return Some(Bracket {
                cuts: vec![first, last],
                open: Some((first, last - first)),
                coarse: true,
            });
        }
        let coded = (low, until);
        let mut top = last;
        for block in (first..last).step_by(BLOCK) {
            if !self.usable(block, from, &coded)? {
                top = block;
                break;
            }
        }
        let mut bottom = first;
        for block in (first..last).step_by(BLOCK).rev() {
            if !self.usable(block, to, &coded)? {
                bottom = block + BLOCK;
                break;
            }
        }
        let mut cuts = Vec::new();
        let mut legal: Option<Span> = None;
        for cut in (first..=last).step_by(BLOCK) {
            if !self.aligned(cut, from, to) {
                continue;
            }
            // At most one record can lie across the cut without being verified
            // on either side. Read it through the cut.
            if b.run.lo == a.run.hi + 1
                && !self
                    .records
                    .walk(self.reader, &[(0, from), (cut, to)], a.run.hi, self.work)?
                    .ok
            {
                continue;
            }
            legal = Some((legal.map_or(cut, |l| l.0), cut));
            if (bottom..=top).contains(&cut) {
                cuts.push(cut);
            }
        }
        let decoded = self.decodable(&mut cuts, from, to)?;
        Some(Bracket {
            cuts,
            open: legal
                .filter(|l| l.1 > l.0 && !decoded)
                .map(|l| (l.0, l.1 - l.0)),
            coarse: false,
        })
    }

    fn bridge(&mut self, a: &Node, b: &Node) -> Option<Option<Cuts>> {
        let (from, to) = (a.run.shift, b.run.shift);
        let Bracket {
            mut cuts,
            open,
            coarse,
        } = self.bracket(a, b)?;
        let mut shared = false;
        if let Some(&(.., low, high)) = self
            .task
            .bounds
            .iter()
            .find(|limit| (limit.0, limit.1) == (from, to))
        {
            // Limits that leave nothing were derived from a wrong neighbour.
            if !coarse && cuts.iter().any(|c| (low..=high).contains(c)) {
                let before = cuts.len();
                cuts.retain(|c| (low..=high).contains(c));
                shared = cuts.len() < before;
            }
        }
        let (Some(&low), Some(&high)) = (cuts.first(), cuts.last()) else {
            return Some(None);
        };
        if coarse {
            let mut options = (low..=high)
                .step_by(BLOCK)
                .filter(|&c| self.aligned(c, from, to));
            let at = if self.earliest {
                options.next()
            } else {
                options.max_by_key(|&c| (alignment(c), std::cmp::Reverse(c)))
            };
            return Some(at.map(|c| Cuts {
                at: vec![c],
                open,
                many: true,
                shared,
            }));
        }
        if self.earliest && cuts.len() > 1 {
            return Some(Some(Cuts {
                at: vec![low],
                open,
                many: true,
                shared,
            }));
        }
        let mut classes: Vec<usize> = vec![cuts[0]];
        let mut many = false;
        for pair in cuts.windows(2) {
            let same = self.equal(pair[0], pair[1], from, to)?;
            if same {
                let current = classes.last_mut()?;
                if alignment(pair[1]) > alignment(*current) {
                    *current = pair[1];
                }
            } else if classes.len() == MAX_VARIANTS {
                many = true;
                break;
            } else {
                classes.push(pair[1]);
            }
        }
        if many {
            let best = cuts
                .iter()
                .copied()
                .max_by_key(|&c| (self.meets(c, from), alignment(c), std::cmp::Reverse(c)))?;
            classes = vec![best];
        }
        classes.sort_by_key(|&c| std::cmp::Reverse((self.meets(c, from), alignment(c))));
        // Units smaller than a block allow cuts this search doesn't consider.
        let fine = self.task.region.is_some_and(|r| r.unit < BLOCK);
        Some(Some(Cuts {
            many,
            open: if fine {
                Some((low.saturating_sub(BLOCK), high - low + 2 * BLOCK))
            } else {
                open
            },
            at: classes,
            shared,
        }))
    }

    // Motion JPEG frames can be decoded on their own. If any cut inside a frame
    // yields a complete picture, drop those that don't. A frame that never
    // decodes was damaged before, or isn't JPEG, and decides nothing. Returns
    // whether a complete decode confirmed the remaining cuts.
    fn decodable(&mut self, cuts: &mut Vec<usize>, from: isize, to: isize) -> Option<bool> {
        let (Records::Avi(chunks), Some(&first), Some(&last)) =
            (self.records, cuts.first(), cuts.last())
        else {
            return Some(false);
        };
        if first == last {
            return Some(false);
        }
        let i = chunks.spans.partition_point(|s| s.0 < first);
        let Some(&(pos, len)) = i.checked_sub(1).and_then(|i| chunks.spans.get(i)) else {
            return Some(false);
        };
        if last > pos + len || len > 4 * MIB || pos + 8 >= first {
            return Some(false);
        }
        let mut good = Vec::new();
        for &cut in cuts.iter() {
            *self.work = self.work.checked_sub(len)?;
            let body = self
                .reader
                .collect(&[(0, from), (cut, to)], pos + 8, len - 8)?;
            match body.map_or(jpeg::Probe::Broken, |b| jpeg::probe(&b)) {
                jpeg::Probe::Complete(_) => good.push(cut),
                jpeg::Probe::Unsupported => return Some(false),
                _ => (),
            }
        }
        let decoded = !good.is_empty();
        if decoded {
            *cuts = good;
        }
        Some(decoded)
    }

    fn cuts(&mut self, nodes: &[Node], i: usize, j: usize) -> Option<Option<Cuts>> {
        if let Some(known) = self.memo.get(&(i, j)) {
            return Some(known.clone());
        }
        let cuts = self.bridge(&nodes[i], &nodes[j])?;
        if self.memo.len() >= 131_072 {
            return None;
        }
        self.memo.insert((i, j), cuts.clone());
        Some(cuts)
    }

    // Do two partial results hold the same bytes up to `end`? Only read where
    // their mappings differ.
    fn same(&mut self, a: &Rc<Step>, b: &Rc<Step>, end: usize) -> Option<bool> {
        let (a, b) = (a.chain(), b.chain());
        let shared = a
            .iter()
            .zip(&b)
            .take_while(|(x, y)| Rc::ptr_eq(x, y))
            .count();
        let (a, b) = (
            &a[shared.saturating_sub(1)..],
            &b[shared.saturating_sub(1)..],
        );
        let mut pos = a[0].cut.min(b[0].cut);
        let (mut i, mut j) = (0, 0);
        while pos < end {
            while a.get(i + 1).is_some_and(|s| s.cut <= pos) {
                i += 1;
            }
            while b.get(j + 1).is_some_and(|s| s.cut <= pos) {
                j += 1;
            }
            let next = end
                .min(a.get(i + 1).map_or(end, |s| s.cut))
                .min(b.get(j + 1).map_or(end, |s| s.cut));
            if a[i].shift != b[j].shift && !self.equal(pos, next, a[i].shift, b[j].shift)? {
                return Some(false);
            }
            pos = next;
        }
        Some(true)
    }

    // Returns Some(false) if there are too many distinct results.
    fn push(&mut self, list: &mut Vec<Rc<Step>>, step: Rc<Step>, end: usize) -> Option<bool> {
        for known in list.iter_mut() {
            if self.same(known, &step, end.max(known.cut).max(step.cut))? {
                // Keep the doubt if either way of reaching this content had one.
                if known.uncertain.is_none() && step.uncertain.is_some() {
                    *known = step;
                }
                return Some(true);
            }
        }
        list.push(step);
        Some(list.len() <= MAX_VARIANTS)
    }

    // `spread` keeps one result per possible cut. Otherwise a cut that can't be
    // placed is recorded as an uncertain span of a single result.
    fn paths(
        &mut self,
        nodes: &[Node],
        limit: usize,
        spread: bool,
        from: &[usize],
        to: &[usize],
    ) -> Option<std::result::Result<Ends, ()>> {
        let mut parts: Vec<Vec<Rc<Step>>> = vec![Vec::new(); nodes.len()];
        let mut cost = vec![usize::MAX; nodes.len()];
        cost[0] = 0;
        parts[0].push(Rc::new(Step {
            parent: None,
            cut: 0,
            shift: nodes[0].run.shift,
            uncertain: None,
            weak: false,
            shared: false,
        }));
        let mut last = 0;
        for j in 1..nodes.len() {
            let pos = nodes[j].first;
            if pos.saturating_sub(last) >= 8 * MIB && pos < self.task.size {
                self.reader
                    .progress(VideoPhase::Compare, pos, self.task.size)?;
                last = pos;
            }
            if from[j].saturating_add(to[j]) > limit {
                continue;
            }
            for i in 0..j {
                if parts[i].is_empty()
                    || cost[i] + 1 + to[j] > limit
                    || cost[i] + 1 > cost[j]
                    || !self.follows(&nodes[i], &nodes[j])
                {
                    continue;
                }
                let Some(cuts) = self.cuts(nodes, i, j)? else {
                    continue;
                };
                let single = cuts.many || cuts.at.len() > 1 && !spread;
                let options = if single { &cuts.at[..1] } else { &cuts.at[..] };
                for parent in parts[i].clone() {
                    for &cut in options.iter().filter(|&&c| c > parent.cut) {
                        if cost[i] + 1 < cost[j] {
                            cost[j] = cost[i] + 1;
                            parts[j].clear();
                        }
                        let step = Rc::new(Step {
                            weak: parent.weak || nodes[j].weak,
                            shared: parent.shared || cuts.shared,
                            parent: Some(parent.clone()),
                            cut,
                            shift: nodes[j].run.shift,
                            uncertain: cuts.open,
                        });
                        let mut list = std::mem::take(&mut parts[j]);
                        let fits = self.push(&mut list, step, 0)?;
                        parts[j] = list;
                        if !fits {
                            return Some(Err(()));
                        }
                    }
                }
            }
        }
        let count = self.records.len();
        let mut ends: Vec<(Rc<Step>, usize)> = Vec::new();
        for (node, list) in nodes.iter().zip(&parts) {
            let size = match node.goal {
                Some(g) => self.task.goals[g].size,
                None if self.task.goals.is_empty() && node.run.hi == count => self.task.size,
                None => continue,
            };
            'next: for step in list {
                for (known, n) in &ends {
                    if *n == size && self.same(known, step, size)? {
                        continue 'next;
                    }
                }
                ends.push((step.clone(), size));
                if ends.len() > MAX_VARIANTS {
                    return Some(Err(()));
                }
            }
        }
        Some(Ok(ends))
    }

    fn variant(&self, nodes: &[Node], step: &Rc<Step>, size: usize) -> Variant {
        let steps = step.chain();
        let mut uncertain: Vec<_> = steps.iter().filter_map(|s| s.uncertain).collect();
        if self.task.goals.is_empty() {
            // No later header confirms where the last run ends.
            let reach = nodes
                .iter()
                .filter(|n| n.run.shift == step.shift && n.run.hi == self.records.len())
                .map(|n| n.reach)
                .max()
                .unwrap_or(step.cut)
                .next_multiple_of(BLOCK);
            if reach < size {
                uncertain.push((reach, size - reach));
            }
        }
        Variant {
            pieces: steps.iter().map(|s| (s.cut, s.shift)).collect(),
            size,
            uncertain,
            weak: step.weak,
            shared: step.shared,
        }
    }

    // The sequence of runs, if there is only one with the fewest cuts.
    fn layout(&mut self) -> Option<Option<Layout>> {
        self.escaped = self.records.escaped() && self.padding_free()?;
        let count = self.records.len();
        let unit = self.task.region.map_or(BLOCK, |r| r.unit.max(BLOCK));
        let make = |shifts, cuts, size: usize| {
            Some(Some(Layout {
                base: self.task.base,
                id: self.task.id,
                shifts,
                cuts,
                size: size.next_multiple_of(unit),
            }))
        };
        let nodes = self.nodes(false)?;
        let straight = |g: &Goal| g.shift == self.task.base as isize;
        if nodes[0].run.hi == count {
            if let Some(goal) = self.task.goals.iter().find(|g| straight(g)) {
                return make(vec![goal.shift], Vec::new(), goal.size);
            }
        }
        if nodes.len() > 4096 {
            return Some(None);
        }
        let mut cost = vec![usize::MAX; nodes.len()];
        let mut ways = vec![0usize; nodes.len()];
        let mut previous = vec![(0, (0, 0)); nodes.len()];
        (cost[0], ways[0]) = (0, 1);
        let (_, to) = self.distances(&nodes);
        for j in 1..nodes.len() {
            for i in 0..j {
                if cost[i] == usize::MAX
                    || cost[i] + 1 > cost[j]
                    || to[j] > MAX_FRAGMENTS
                    || !self.follows(&nodes[i], &nodes[j])
                {
                    continue;
                }
                let cuts = self.bracket(&nodes[i], &nodes[j])?.cuts;
                let (Some(&low), Some(&high)) = (cuts.first(), cuts.last()) else {
                    continue;
                };
                if cost[i] + 1 < cost[j] {
                    (cost[j], ways[j]) = (cost[i] + 1, 0);
                    previous[j] = (i, (low, high));
                }
                ways[j] = (ways[j] + ways[i]).min(2);
            }
        }
        let done = |n: &Node| match n.goal {
            Some(g) => Some(self.task.goals[g].size),
            None if self.task.goals.is_empty() && n.run.hi == count => Some(self.task.size),
            None => None,
        };
        let ends: Vec<_> = (1..nodes.len())
            .filter(|&i| cost[i] < usize::MAX && done(&nodes[i]).is_some())
            .collect();
        let [end] = ends[..] else {
            return Some(None);
        };
        if ways[end] != 1 {
            return Some(None);
        }
        let (mut shifts, mut cuts) = (Vec::new(), Vec::new());
        let mut i = end;
        while i != 0 {
            shifts.push(nodes[i].run.shift);
            cuts.push(previous[i].1);
            i = previous[i].0;
        }
        shifts.push(nodes[0].run.shift);
        shifts.reverse();
        cuts.reverse();
        make(shifts, cuts, done(&nodes[end]).unwrap_or(0))
    }

    fn run(&mut self) -> Option<Solution> {
        self.escaped = self.records.escaped() && self.padding_free()?;
        self.memo.clear();
        let mut nodes = Vec::new();
        for singles in [false, true] {
            nodes = self.nodes(singles)?;
            self.memo.clear();
            if nodes.len() > MAX_NODES {
                return Some(Solution::TooManyRuns);
            }
            // Charge quadratic comparisons even if every header is cached.
            *self.work = self.work.checked_sub(nodes.len() * nodes.len() * 8)?;
            let (from, to) = self.distances(&nodes);
            let best = from.iter().zip(&to).map(|(a, b)| a + b).min().unwrap_or(0);
            if best > MAX_FRAGMENTS {
                continue;
            }
            for limit in best..best + 3 {
                let ends = match self.paths(&nodes, limit, true, &from, &to)? {
                    Ok(ends) => ends,
                    Err(()) => match self.paths(&nodes, limit, false, &from, &to)? {
                        Ok(ends) => ends,
                        Err(()) => return Some(Solution::TooMany),
                    },
                };
                if ends.is_empty() {
                    continue;
                }
                let limit = self.reader.size();
                let mut list: Vec<_> = ends
                    .iter()
                    .map(|(step, size)| self.variant(&nodes, step, *size))
                    .collect();
                list.retain(|v| ranges(&v.pieces, v.size, limit).is_some());
                if list.is_empty() && !self.earliest {
                    // Independent guesses used the same bytes twice.
                    self.earliest = true;
                    return self.run();
                }
                return Some(Solution::Variants(list));
            }
        }
        let spans = self.records.spans();
        let mut covered = vec![false; spans.len()];
        for node in nodes.iter().filter(|n| !n.weak) {
            // Only the record after it proves that a record's body is in place.
            let last = node.run.hi - usize::from(node.goal.is_none() && node.run.hi > node.run.lo);
            covered[node.run.lo..last].fill(true);
        }
        let sum = |found: bool| {
            spans
                .iter()
                .zip(&covered)
                .filter(|(_, &c)| c || !found)
                .map(|(s, _)| s.1)
                .sum()
        };
        Some(Solution::Incomplete(sum(true), sum(false)))
    }
}

pub(crate) fn solve(task: &Task, reader: &mut Reader, work: &mut usize) -> Option<Solution> {
    solver(task, reader, work).run()
}

pub(crate) fn layout(task: &Task, reader: &mut Reader, work: &mut usize) -> Option<Option<Layout>> {
    solver(task, reader, work).layout()
}

fn solver<'a, 'b, 'r>(
    task: &'a Task<'a>,
    reader: &'b mut Reader<'r>,
    work: &'b mut usize,
) -> Solver<'a, 'b, 'r> {
    Solver {
        task,
        reader,
        work,
        records: &task.entry.records,
        escaped: false,
        earliest: false,
        memo: HashMap::new(),
    }
}

/// Walk all records again through the final mapping, independent of how it was
/// found, and hash every result that will be offered next to others.
pub(crate) fn verify(
    task: &Task,
    reader: &mut Reader,
    variants: Vec<Variant>,
    several: bool,
    kind: &str,
    proof: &'static str,
    work: &mut usize,
) -> Option<Vec<(Join, Option<String>)>> {
    const STEP: usize = 8 * MIB;
    struct Candidate {
        variant: Variant,
        ranges: Vec<Span>,
        hash: Sha256,
        key: bool,
        alive: bool,
    }
    let records = &task.entry.records;
    let doubtful =
        several || variants.len() > 1 || variants.iter().any(|v| v.weak || !v.uncertain.is_empty());
    let limit = reader.size();
    let mut list: Vec<_> = variants
        .into_iter()
        .filter_map(|variant| {
            Some(Candidate {
                ranges: ranges(&variant.pieces, variant.size, limit)?,
                variant,
                hash: Sha256::new(),
                key: false,
                alive: true,
            })
        })
        .collect();
    // Hashing costs far more than checking headers.
    let hashed = several || list.len() > 1;
    // Overlapping runs contradict each other. Offer nothing.
    let total = list.iter().map(|c| c.variant.size).max().unwrap_or(0);
    let mut next = 0;
    for base in (0..total).step_by(STEP) {
        let stop = (base + STEP).min(total);
        let last = records.spans().partition_point(|s| s.0 < stop);
        for i in 0..list.len() {
            let (before, rest) = list.split_at_mut(i);
            let c = &mut rest[0];
            if !c.alive {
                continue;
            }
            for record in next..last {
                let walk = records.walk(reader, &c.variant.pieces, record, work)?;
                c.alive &= walk.ok;
                c.key |= walk.key;
            }
            if !hashed || !c.alive {
                continue;
            }
            // Results often share a long beginning. Hash it once.
            let prefix = |v: &Variant| v.pieces.partition_point(|p| p.0 < stop);
            let n = prefix(&c.variant);
            if let Some(twin) = before.iter().find(|o| {
                o.alive
                    && o.variant.size.min(stop) == c.variant.size.min(stop)
                    && prefix(&o.variant) == n
                    && o.variant.pieces[..n] == c.variant.pieces[..n]
            }) {
                c.hash = twin.hash.clone();
                continue;
            }
            let mut pos = base;
            for (k, &(start, shift)) in c.variant.pieces.iter().enumerate() {
                let end = c
                    .variant
                    .pieces
                    .get(k + 1)
                    .map_or(c.variant.size, |p| p.0)
                    .min(stop);
                while pos >= start && pos < end {
                    let n = MIB.min(end - pos);
                    c.hash
                        .update(reader.read(pos.checked_add_signed(shift)?, n)?);
                    pos += n;
                }
            }
        }
        next = last;
        reader.progress(VideoPhase::Validate, stop, total)?;
    }
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for c in list.into_iter().filter(|c| c.alive && c.key) {
        let digest = hashed.then(|| format!("{:x}", c.hash.finalize()));
        if digest.as_ref().is_some_and(|d| !seen.insert(d.clone())) {
            continue;
        }
        let proof = if !doubtful && c.variant.shared {
            "片段按索引定位，部分断点依据相邻文件的占用范围确定，样本边界均已核对，请播放检查"
        } else if !doubtful {
            proof
        } else if c.variant.weak {
            "个别片段仅由单个样本定位，归属待核对"
        } else if !c.variant.uncertain.is_empty() {
            "片段均已定位，部分断点无法唯一确定，断点附近的画面或声音可能异常"
        } else {
            "副本或断点不同，帧结构均可匹配，归属待核对"
        };
        out.push((
            Join {
                ranges: c.ranges,
                kind: kind.to_owned(),
                proof,
                grade: if doubtful { "D" } else { "C" },
                uncertain: c.variant.uncertain,
            },
            digest,
        ));
    }
    Some(out)
}
