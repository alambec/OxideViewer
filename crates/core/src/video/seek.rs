//! What to send a decoder so that it outputs one frame: the units that
//! follow what it was given, or a restart from a key. Pure: the viewer
//! (WebCodecs, or a software MPEG-2 decoder) carries it out.
//!
//! The key a frame is decoded from is the last key decoded before it that
//! is not presented after it: a leading picture (decoded after its key,
//! presented before it: the B pictures of an open MPEG-2 GOP, the RASL
//! pictures of a CRA) may refer to the pictures before its key, so it is
//! decoded from the key before. The units sent reach every unit presented
//! up to the frame (a decoder outputs in presentation order), then
//! [`VideoIndex::reorder_depth`] more, so that a decoder that outputs as
//! soon as it may does output the frame; when the stream ends first, a
//! flush is asked.

use std::ops::Range;

use serde::{Deserialize, Serialize};

use super::VideoIndex;

/// What the decoder was given since it was configured.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecoderState {
    /// The key it last started from; `None` when it is unconfigured, was
    /// reset, or was flushed (WebCodecs then wants a key next).
    pub started_at: Option<u32>,
    /// Decoding rank of the next unit it would take.
    pub next: u32,
    /// The last frame (presentation rank) it output since it started.
    pub output: Option<u32>,
}

/// The units to send for a frame, in decoding order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SeekPlan {
    /// Send `units` after what was sent (empty when the frame is already
    /// on its way).
    Continue { units: Range<u32>, flush: bool },
    /// Reset the decoder (what it holds is dropped), then send `units`,
    /// which start at key `from_key`.
    Restart {
        from_key: u32,
        units: Range<u32>,
        flush: bool,
    },
}

impl SeekPlan {
    /// The units to send.
    pub fn units(&self) -> Range<u32> {
        match self {
            SeekPlan::Continue { units, .. } | SeekPlan::Restart { units, .. } => units.clone(),
        }
    }

    /// Whether the decoder is to be flushed after them: the stream ends
    /// before the frame is sure to come out. After a flush the next plan
    /// restarts from a key ([`DecoderState::started_at`] `None`).
    pub fn flush(&self) -> bool {
        match self {
            SeekPlan::Continue { flush, .. } | SeekPlan::Restart { flush, .. } => *flush,
        }
    }

    /// The state of the decoder once the plan is sent (before any output).
    pub fn sent(&self, state: &DecoderState) -> DecoderState {
        let units = self.units();
        match self {
            _ if self.flush() => DecoderState {
                started_at: None,
                next: units.end,
                output: None,
            },
            SeekPlan::Continue { .. } => DecoderState {
                next: units.end.max(state.next),
                ..*state
            },
            SeekPlan::Restart { from_key, .. } => DecoderState {
                started_at: Some(*from_key),
                next: units.end,
                output: None,
            },
        }
    }
}

/// The key frame `target` (presentation rank) is decoded from: the last
/// key decoded at or before it and not presented after it.
pub fn start_key(index: &VideoIndex, target: u32) -> Option<u32> {
    let unit = index.frame(target as usize)?;
    index.units[..=unit.decode as usize]
        .iter()
        .rev()
        .find(|u| u.key && u.present <= target)
        .map(|u| u.decode)
}

/// One past the last unit, from key `key`, presented at or before `target`:
/// the units after the next key that is decoded after `target`'s unit are
/// all presented after it.
fn needed_end(index: &VideoIndex, key: u32, target: u32) -> u32 {
    let decode = index.frame(target as usize).map_or(key, |u| u.decode);
    let mut end = decode + 1;
    for u in &index.units[key as usize..] {
        if u.key && u.decode > decode {
            break;
        }
        if u.present <= target {
            end = end.max(u.decode + 1);
        }
    }
    end
}

/// What to send `state`'s decoder for it to output frame `target`
/// (presentation rank); `None` for a frame out of the video. The caller
/// first looks for the frame among those already output and kept.
pub fn plan_seek(index: &VideoIndex, state: &DecoderState, target: u32) -> Option<SeekPlan> {
    let key = start_key(index, target)?;
    let len = index.units.len() as u32;
    let end = (needed_end(index, key, target) + index.reorder_depth).min(len);
    let flush = end == len;
    let continues = state.started_at.is_some_and(|s| s <= key)
        && state.next >= key
        && state.output.is_none_or(|o| o < target);
    if continues {
        return Some(SeekPlan::Continue {
            units: state.next..end.max(state.next),
            flush,
        });
    }
    Some(SeekPlan::Restart {
        from_key: key,
        units: key..end,
        flush,
    })
}
