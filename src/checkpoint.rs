//! Mid-stream decode state snapshots ("checkpoints") that let a Sound resume
//! decoding at a position it has already passed, without rescanning from the
//! start.
//!
//! See [Sound::checkpoint][crate::Sound::checkpoint] and
//! [Sound::seek_back][crate::Sound::seek_back].

use std::collections::BTreeMap;
use std::time::Duration;

/// A snapshot of mid-stream decode state sufficient to resume decoding
/// later without rescanning the whole stream from the start.
///
/// Returned by [Sound::checkpoint][crate::Sound::checkpoint]. Just a
/// position and a byte offset -- apparently enough for every
/// checkpoint-capable decoder so far (currently only
/// [Mbop3Decoder][crate::sounds::decoders::Mbop3Decoder]) to resume from
/// without a format-specific snapshot. If a future format needs more than
/// this, this type will need to grow back into something format-specific.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Checkpoint {
    /// The position in the stream this checkpoint was taken at.
    pub position: Duration,
    /// The file byte offset of the next not-yet-decoded data as of this
    /// checkpoint, i.e. where a reader must be positioned before a decoder
    /// is reconstructed from it.
    pub byte_offset: u64,
}

/// A bounded collection of [Checkpoint]s keyed by position, supporting
/// "nearest checkpoint at or before a target position" lookups for seeking
/// backward.
pub struct CheckpointTable {
    checkpoints: BTreeMap<Duration, Checkpoint>,
    max_checkpoints: usize,
}

impl CheckpointTable {
    /// Create an empty table that retains at most `max_checkpoints` entries.
    pub fn new(max_checkpoints: usize) -> Self {
        CheckpointTable {
            checkpoints: BTreeMap::new(),
            max_checkpoints,
        }
    }

    /// The number of checkpoints currently retained.
    pub fn len(&self) -> usize {
        self.checkpoints.len()
    }

    /// Whether the table currently retains no checkpoints.
    pub fn is_empty(&self) -> bool {
        self.checkpoints.is_empty()
    }

    /// Insert `checkpoint`, keyed by its own position. If this exceeds
    /// `max_checkpoints`, the oldest (lowest position) checkpoint(s) are
    /// evicted first.
    pub fn insert(&mut self, checkpoint: Checkpoint) {
        self.checkpoints.insert(checkpoint.position, checkpoint);
        while self.checkpoints.len() > self.max_checkpoints {
            let Some(&oldest) = self.checkpoints.keys().next() else {
                break;
            };
            self.checkpoints.remove(&oldest);
        }
    }

    /// The checkpoint with the greatest position that is still `<= target`,
    /// or `None` if every retained checkpoint is after `target` (including
    /// when the table is empty). Callers should fall back to seeking from
    /// the very start of the sound in that case.
    pub fn nearest_before(&self, target: Duration) -> Option<&Checkpoint> {
        self.checkpoints
            .range(..=target)
            .next_back()
            .map(|(_, checkpoint)| checkpoint)
    }
}

#[cfg(test)]
#[path = "./tests/checkpoint.rs"]
mod tests;
