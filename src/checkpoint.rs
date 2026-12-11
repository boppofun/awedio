//! Mid-stream decode state snapshots ("checkpoints") that let a Sound resume
//! decoding at a position it has already passed, without rescanning from the
//! start.
//!
//! See [Sound::checkpoint][crate::Sound::checkpoint] and
//! [Sound::seek_back][crate::Sound::seek_back].

use std::collections::BTreeMap;
use std::time::Duration;

/// A decoder-format-specific snapshot of mid-stream decode state.
///
/// Returned by [Sound::checkpoint][crate::Sound::checkpoint]. Each decoder
/// format that supports checkpointing contributes its own variant.
#[derive(Clone, Copy)]
pub enum Checkpoint {
    /// A checkpoint for
    /// [Mbop3Decoder][crate::sounds::decoders::Mbop3Decoder].
    #[cfg(feature = "mbop3-mp3")]
    Mp3(crate::sounds::decoders::Mp3Checkpoint),
}

impl Checkpoint {
    /// The position in the stream this checkpoint was taken at.
    pub fn position(&self) -> Duration {
        match self {
            #[cfg(feature = "mbop3-mp3")]
            Checkpoint::Mp3(checkpoint) => checkpoint.position(),
            // No variant can ever be constructed without at least one
            // checkpoint-capable decoder feature enabled, but `&Checkpoint`
            // is still considered inhabited for exhaustiveness purposes.
            #[cfg(not(feature = "mbop3-mp3"))]
            _ => unreachable!("Checkpoint is uninhabited without a checkpoint-capable decoder feature"),
        }
    }
}

/// Configures automatic checkpoint-taking: how often and how many are kept.
#[derive(Debug, Clone, Copy)]
pub struct CheckpointPolicy {
    /// How much playback position must advance between automatically-taken
    /// checkpoints.
    pub interval: Duration,
    /// The maximum number of checkpoints retained at once. Once exceeded,
    /// the oldest (lowest position) checkpoint is evicted first. This bounds
    /// memory use to roughly `max_checkpoints` times the size of one
    /// checkpoint, regardless of how long the sound plays.
    pub max_checkpoints: usize,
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
        self.checkpoints.insert(checkpoint.position(), checkpoint);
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
