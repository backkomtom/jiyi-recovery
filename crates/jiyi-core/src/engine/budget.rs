//! One budget per volume and engine invocation, shared by every metadata walk.
//! Sequential carving and explicit linear passes use their own window budgets.
use crate::MIB;
use std::{cell::Cell, io};

pub(crate) struct Budget {
    reads: Cell<usize>,
    directories: Cell<usize>,
    probes: Cell<usize>,
    limit: Cell<Option<&'static str>>,
}

impl Budget {
    pub(super) fn new(size: usize) -> Self {
        Self {
            reads: size
                .saturating_mul(16)
                .clamp(128 * MIB, 16 * 1024 * MIB)
                .into(),
            directories: size.saturating_mul(2).clamp(32 * MIB, 1024 * MIB).into(),
            probes: (size / 32).clamp(1 << 20, 1 << 27).into(),
            limit: Cell::new(None),
        }
    }

    // Some recovery paths intentionally tolerate a bad node and try a backup.
    // Keep the first limit sticky even if the caller turns the I/O error into None.
    fn charge(
        &self,
        remaining: &Cell<usize>,
        amount: usize,
        reason: &'static str,
    ) -> io::Result<()> {
        self.check()?;
        if let Some(left) = remaining.get().checked_sub(amount) {
            remaining.set(left);
            return Ok(());
        }
        self.limit.set(Some(reason));
        self.check()
    }

    pub(super) fn read(&self, count: usize) -> io::Result<()> {
        self.probes(1)?;
        self.charge(&self.reads, count, "reads")
    }

    pub(crate) fn directory(&self, bytes: usize) -> io::Result<()> {
        self.charge(&self.directories, bytes, "reads")
    }

    pub(crate) fn probes(&self, count: usize) -> io::Result<()> {
        self.charge(&self.probes, count, "probes")
    }

    pub(super) fn limit(&self) -> Option<&'static str> {
        self.limit.get()
    }

    pub(crate) fn check(&self) -> io::Result<()> {
        match self.limit() {
            Some("reads") => Err(io::Error::other("文件系统元数据读取量达到上限")),
            Some(_) => Err(io::Error::other("文件系统元数据解析次数达到上限")),
            None => Ok(()),
        }
    }

    #[cfg(test)]
    pub(crate) fn restrict(&self, reads: usize, probes: usize) {
        self.reads.set(reads);
        self.probes.set(probes);
    }
}
