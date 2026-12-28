//! Evidence shared between files: one source byte belongs to one file.
//!
//! Where a cut can't be placed by its own file, the neighbouring files often
//! limit it. A run can't extend past the latest possible start of the next run,
//! nor start before the earliest possible end of the previous one. Each cut ends
//! one run and starts another, so a limit at one place carries over to the next.
//! In tightly packed data the limits usually meet at a single position.
use super::*;
use std::collections::HashMap;

/// Displacements before and after a cut, and its smallest and largest position.
pub(crate) type Bound = (isize, isize, usize, usize);

/// One file whose sequence of runs is unambiguous, though its cuts may not be.
#[derive(Clone, Debug)]
pub(crate) struct Layout {
    pub base: usize,
    pub id: u32,
    pub shifts: Vec<isize>,
    pub cuts: Vec<Span>,
    /// Logical end, rounded up to the allocation unit.
    pub size: usize,
}

impl Layout {
    fn start(&self, run: usize) -> Span {
        match run.checked_sub(1) {
            None => (self.base, self.base),
            Some(i) => self.shifted(self.cuts[i], run),
        }
    }

    fn end(&self, run: usize) -> Span {
        let cut = self.cuts.get(run).copied();
        self.shifted(cut.unwrap_or((self.size, self.size)), run)
    }

    fn shifted(&self, cut: Span, run: usize) -> Span {
        let shift = self.shifts[run];
        (
            cut.0.wrapping_add_signed(shift),
            cut.1.wrapping_add_signed(shift),
        )
    }
}

// Tighten until nothing changes. Err names a file that contradicts another.
fn propagate(files: &mut [Layout]) -> std::result::Result<(), [usize; 2]> {
    let mut runs: Vec<_> = files
        .iter()
        .enumerate()
        .flat_map(|(f, layout)| (0..layout.shifts.len()).map(move |r| (layout.start(r).1, f, r)))
        .collect();
    runs.sort_unstable();
    for _ in 0..4096 {
        let mut changed = false;
        let mut step = |a: (usize, usize), b: (usize, usize)| {
            let (end, start) = (files[a.0].end(a.1), files[b.0].start(b.1));
            if end.0 > start.1 {
                return Err([a.0, b.0]);
            }
            if end.1 > start.1 {
                // Only a cut can have two different limits.
                files[a.0].cuts[a.1].1 -= end.1 - start.1;
                changed = true;
            }
            if start.0 < end.0 {
                files[b.0].cuts[b.1 - 1].0 += end.0 - start.0;
                changed = true;
            }
            Ok(())
        };
        for pair in runs.windows(2) {
            step((pair[0].1, pair[0].2), (pair[1].1, pair[1].2))?;
        }
        for pair in runs.windows(2).rev() {
            step((pair[0].1, pair[0].2), (pair[1].1, pair[1].2))?;
        }
        if !changed {
            break;
        }
    }
    Ok(())
}

/// Files that contradict each other, such as copies sharing a run, take no part.
pub(crate) fn narrow(mut files: Vec<Layout>) -> HashMap<(usize, u32), Vec<Bound>> {
    for _ in 0..256 {
        let mut trial = files.clone();
        match propagate(&mut trial) {
            Ok(()) => {
                return trial
                    .into_iter()
                    .map(|f| {
                        let bounds = f
                            .cuts
                            .iter()
                            .zip(f.shifts.windows(2))
                            .map(|(cut, s)| (s[0], s[1], cut.0, cut.1))
                            .collect();
                        ((f.base, f.id), bounds)
                    })
                    .collect()
            }
            Err(pair) => {
                let mut index = 0;
                files.retain(|_| {
                    index += 1;
                    !pair.contains(&(index - 1))
                });
            }
        }
    }
    HashMap::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    // Physical blocks: A0 A1 | B0 B1 | A2 A3 | B2 B3, each cut known to +-1.
    fn packed() -> Vec<Layout> {
        let file = |base: isize, second: isize, id| Layout {
            base: base as usize,
            id,
            shifts: vec![base, second - 20],
            cuts: vec![(10, 30)],
            size: 40,
        };
        vec![file(0, 40, 0), file(20, 60, 1)]
    }

    #[test]
    fn packed_runs_fix_each_others_cuts() {
        let bounds = narrow(packed());
        assert_eq!(bounds[&(0, 0)], [(0, 20, 20, 20)]);
        assert_eq!(bounds[&(20, 1)], [(20, 40, 20, 20)]);
    }

    #[test]
    fn free_space_leaves_the_remaining_doubt() {
        let mut files = packed();
        files.pop();
        assert_eq!(narrow(files)[&(0, 0)], [(0, 20, 10, 30)]);
    }

    #[test]
    fn contradicting_files_do_not_constrain_anyone() {
        let mut files = packed();
        files.push(Layout {
            base: 5,
            id: 2,
            shifts: vec![5],
            cuts: vec![],
            size: 40,
        });
        let bounds = narrow(files);
        assert!(!bounds.contains_key(&(5, 2)));
        assert!(bounds.len() < 3);
    }
}
