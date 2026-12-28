//! Infer one interleaved AAC-LC track. MP4 carries raw AAC, without ADTS
//! lengths. Walk the syntax up to ID_END for every sample, never search for
//! byte signatures in the gap or borrow audio from a reference recording.
use super::*;
use oxideav_aac::{
    adts::ADTS_SAMPLE_RATES_HZ,
    ics_body::IcsBody,
    ics_info::IcsInfo,
    raw_data_block::{Element, IdSynEle, Walker as AacWalker},
    spectral_data::SpectralData,
};
use oxideav_core::bits::BitReader;

const SAMPLES: usize = 1024;
const AAC_LC: u8 = 2;
pub(super) const MAX_GAP_BYTES: usize = 64 * 1024;

fn channel(bits: &mut BitReader, index: u8, common: Option<&IcsInfo>) -> Option<()> {
    let body = match common {
        Some(info) => IcsBody::parse_with_ics_info(bits, info, AAC_LC, false),
        None => IcsBody::parse(bits, AAC_LC, index, false),
    }
    .ok()?;
    let info = common.or(body.ics_info.as_ref())?;
    SpectralData::parse(bits, info, &body.section_data, index).ok()?;
    Some(())
}

/// One mono or stereo raw_data_block. No implicit SBR, coupling or PCE.
fn packet(bytes: &[u8], index: u8) -> Option<(usize, usize)> {
    let mut bits = BitReader::new(&bytes[..bytes.len().min(1536)]);
    let mut channels = 0;
    for _ in 0..8 {
        match AacWalker::new(&mut bits).next_element_keep_fill().ok()?? {
            Element::ChannelElement {
                kind,
                element_instance_tag: 0,
            } if channels == 0 => {
                channels = match kind {
                    IdSynEle::Sce => 1,
                    IdSynEle::Cpe => 2,
                    _ => return None,
                };
                let mut common = None;
                if channels == 2 && bits.read_bit().ok()? {
                    let info = IcsInfo::parse(&mut bits, AAC_LC, index, true).ok()?;
                    match bits.read_u32(2).ok()? {
                        0 | 2 => (),
                        1 => bits
                            .skip(u32::from(info.num_window_groups) * u32::from(info.max_sfb))
                            .ok()?,
                        _ => return None,
                    }
                    common = Some(info);
                }
                for _ in 0..channels {
                    channel(&mut bits, index, common.as_ref())?;
                }
            }
            Element::Fill { payload_bytes } => {
                if payload_bytes > 0 {
                    // Reject SBR extensions. Encoder tags and ordinary padding are common.
                    if matches!(bits.read_u32(4).ok()?, 13 | 14) {
                        return None;
                    }
                    bits.skip(payload_bytes * 8 - 4).ok()?;
                }
            }
            Element::End if channels != 0 => {
                let len = bits.bit_position() as usize / 8;
                return (len <= bytes.len() && len <= 768 * channels).then_some((len, channels));
            }
            _ => return None,
        }
    }
    None
}

pub(super) struct Audio {
    index: u8,
    channels: usize,
    samples: Vec<(usize, usize)>, // offset in the original mdat, size
    priming: usize,
    duration: usize,
}

impl Audio {
    fn hz(&self) -> usize {
        ADTS_SAMPLE_RATES_HZ[self.index as usize] as usize
    }

    pub(super) fn summary(&self) -> serde_json::Value {
        json!({"codec":"aac-lc", "sample_rate":self.hz(), "channels":self.channels,
               "packets":self.samples.len(), "estimated_priming":self.priming,
               "timing_inferred":true})
    }

    fn parse(
        reader: &mut Reader,
        survey: &Survey,
        range: std::ops::Range<usize>,
        rate: (usize, usize),
        index: u8,
    ) -> Option<Self> {
        let mut audio = Self {
            index,
            channels: 0,
            samples: Vec::new(),
            priming: 0,
            duration: 0,
        };
        let (scale, delta) = rate;
        let hz = audio.hz();
        let ticks = |i: usize| {
            ((i as u128 * delta as u128 * hz as u128 + scale as u128 / 2) / scale as u128) as usize
        };
        let duration = ticks(survey.frames.len());
        let expected = duration.div_ceil(SAMPLES);
        if !(12..=MAX_SAMPLES).contains(&expected) {
            return None;
        }
        let mut from = range.start;
        let mut gaps = 0;
        for (i, frame) in survey.frames.iter().enumerate() {
            let at = frame.at;
            let len = at.checked_sub(from)?;
            if len != 0 {
                gaps += 1;
                audio.append(reader, from - range.start, from, len)?;
                // Decode order can lead presentation by a few frames. Reject
                // accumulating drift even if the final lengths happen to agree.
                if (audio.samples.len() * SAMPLES).abs_diff(ticks(i)) > ticks(5) + 3 * SAMPLES {
                    return None;
                }
            }
            from = at + frame.len;
        }
        if gaps < 6 {
            return None;
        }
        if from < range.end {
            audio.append(reader, from - range.start, from, range.end - from)?;
        }
        // An encoder can prepend one full priming packet. Never pad missing
        // audio or stretch the sample rate to cover an inconsistent timeline.
        audio.priming = match audio.samples.len().checked_sub(expected)? {
            0 => 0,
            1 => SAMPLES,
            _ => return None,
        };
        audio.duration = duration;
        Some(audio)
    }

    fn append(&mut self, reader: &mut Reader, offset: usize, at: usize, len: usize) -> Option<()> {
        if len > MAX_GAP_BYTES {
            return None;
        }
        let bytes = reader.read(at, len)?;
        let mut pos = 0;
        while pos < len {
            let (size, channels) = packet(&bytes[pos..], self.index)?;
            if self.channels != 0 && self.channels != channels || self.samples.len() >= MAX_SAMPLES
            {
                return None;
            }
            self.channels = channels;
            self.samples.push((offset + pos, size));
            pos += size;
        }
        Some(())
    }

    fn description(&self) -> Vec<u8> {
        // MPEG-4 ES descriptor, DecoderConfigDescriptor and AudioSpecificConfig.
        let config =
            u16::from(AAC_LC) << 11 | u16::from(self.index) << 7 | (self.channels as u16) << 3;
        let mut descriptors = vec![3, 25, 0, 2, 0, 4, 17, 0x40, 0x15, 0, 6, 0];
        descriptors.extend([0; 8]); // unknown peak and average bitrates
        descriptors.extend([5, 2]);
        descriptors.extend(config.to_be_bytes());
        descriptors.extend([6, 1, 2]);
        let header = words(&[0, 1, 0, 0, self.channels << 16 | 16, 0, self.hz() << 16]);
        boxed(
            b"mp4a",
            &[&header, &boxed(b"esds", &[&[0; 4], &descriptors])],
        )
    }

    pub(super) fn track(&self, base: usize, movie_duration: usize) -> Vec<u8> {
        let count = self.samples.len();
        let mut sizes = vec![0, 0, count];
        let mut positions = words(&[0, count]);
        for &(offset, len) in &self.samples {
            sizes.push(len);
            positions.extend(((base + offset) as u64).to_be_bytes());
        }
        let duration = self.duration + self.priming;
        let last = duration - (count - 1) * SAMPLES;
        let table = [
            boxed(b"stsd", &[&words(&[0, 1]), &self.description()]),
            full_box(b"stts", &[0, 2, count - 1, SAMPLES, 1, last]),
            full_box(b"stsc", &[0, 1, 1, 1, 1]),
            full_box(b"stsz", &sizes),
            boxed(b"co64", &[&positions]),
        ];
        let minf = boxed(
            b"minf",
            &[
                &full_box(b"smhd", &[0, 0]),
                &data_reference(),
                &boxed(b"stbl", &[&table.concat()]),
            ],
        );
        let mdia = boxed(
            b"mdia",
            &[
                &full_box(b"mdhd", &[0, 0, 0, self.hz(), duration, 0x55c40000]),
                &boxed(b"hdlr", &[&words(&[0, 0]), b"soun", &[0; 13]]),
                &minf,
            ],
        );
        let tkhd = boxed(
            b"tkhd",
            &[
                &words(&[3, 0, 0, 2, 0, movie_duration, 0, 0, 0, 0x01000000]),
                &words(&IDENTITY),
                &[0; 8],
            ],
        );
        let edit = boxed(
            b"edts",
            &[&full_box(
                b"elst",
                &[0, 1, movie_duration, self.priming, 0x10000],
            )],
        );
        boxed(b"trak", &[&tkhd, &edit, &mdia])
    }
}

pub(super) fn recover(
    reader: &mut Reader,
    survey: &Survey,
    start: usize,
    end: usize,
    rate: (usize, usize),
) -> Option<Audio> {
    let mut found = None;
    // The frequency isn't in a raw AAC packet. Different frequencies can use
    // the same Huffman tables, so require a unique match against video timing.
    for index in 3..=11 {
        if let Some(audio) = Audio::parse(reader, survey, start..end, rate, index) {
            if found.is_some() {
                return None;
            }
            found = Some(audio);
        }
        if *reader.remaining == 0 || reader.error.is_some() {
            return None;
        }
    }
    found
}
