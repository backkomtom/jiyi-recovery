//! Records with a known logical position and a header that can be checked in
//! place: video samples made of NAL units, or indexed AVI chunks.
use super::*;
use video::Track;

/// What a header walk established. Bytes after `proven` are payload that no
/// header vouches for, up to `until`, where the next header is expected.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Walk {
    pub ok: bool,
    pub key: bool,
    pub proven: usize,
    pub until: usize,
}

#[derive(PartialEq, Eq)]
pub(crate) struct Chunks {
    pub spans: Vec<Span>,
    pub tags: Vec<[u8; 4]>,
}

#[derive(PartialEq, Eq)]
pub(crate) enum Records {
    Nal(Track),
    Avi(Chunks),
}

impl Records {
    pub fn spans(&self) -> &[Span] {
        match self {
            Self::Nal(track) => &track.samples,
            Self::Avi(chunks) => &chunks.spans,
        }
    }

    pub fn len(&self) -> usize {
        self.spans().len()
    }

    /// Only NAL payloads exclude start codes, so only they reject such blocks.
    pub fn escaped(&self) -> bool {
        matches!(self, Self::Nal(_))
    }

    /// Follow every header of one record through a mapping, including lengths
    /// that are themselves split by a cut.
    pub fn walk(
        &self,
        data: &mut impl VideoData,
        pieces: &[Piece],
        index: usize,
        work: &mut usize,
    ) -> Option<Walk> {
        let (start, len) = self.spans()[index];
        let end = start + len;
        let mut walk = Walk {
            proven: start,
            until: start,
            ..Walk::default()
        };
        let track = match self {
            Self::Avi(chunks) => {
                *work = work.checked_sub(32)?;
                let mut head = [0; 8];
                if fetch(data, pieces, start, &mut head)?
                    && head[..4] == chunks.tags[index]
                    && le(&head, 4) == len - 8
                {
                    walk = Walk {
                        ok: true,
                        key: true,
                        proven: start + 8,
                        until: end,
                    };
                }
                return Some(walk);
            }
            Self::Nal(track) => track,
        };
        let need = track.prefix + 2;
        let mut pos = start;
        let mut picture = false;
        while pos < end {
            *work = work.checked_sub(32)?;
            let mut head = [0; 6];
            if end - pos < need || !fetch(data, pieces, pos, &mut head[..need])? {
                return Some(walk);
            }
            let Some((n, frame, key)) = track.header(&head[..need], end - pos) else {
                return Some(walk);
            };
            walk.proven = pos + need;
            pos += n;
            walk.until = pos;
            picture |= frame;
            walk.key |= key;
        }
        walk.ok = picture;
        Some(walk)
    }
}
