use super::*;

// CheckpointTable is format-agnostic, but a real Checkpoint can currently
// only be produced by Mbop3Decoder, so these tests go through it to get
// real values rather than testing against a type this module can't
// construct any other way.
#[cfg(feature = "mbop3-mp3")]
mod mp3 {
    use super::*;
    use crate::sounds::decoders::Mbop3Decoder;
    use std::time::Duration;

    /// ~16s VBR file, same fixture used by Mbop3Decoder's own seek tests.
    const VBR_FILE: &[u8] =
        include_bytes!("../sounds/decoders/tests/vbr_sweep_16s.mp3");

    fn checkpoint_at(nominal: Duration) -> Checkpoint {
        let mut decoder = Mbop3Decoder::new(std::io::Cursor::new(VBR_FILE));
        decoder.seek_forward(nominal).unwrap();
        decoder.checkpoint()
    }

    #[test]
    fn checkpoint_position_matches_decoder_position_when_taken() {
        let mut decoder = Mbop3Decoder::new(std::io::Cursor::new(VBR_FILE));
        decoder.seek_forward(Duration::from_millis(500)).unwrap();
        let checkpoint = decoder.checkpoint();
        assert_eq!(checkpoint.position, decoder.position());
    }

    #[test]
    fn a_checkpoint_rebuilt_from_its_own_position_and_byte_offset_resumes_decoding_like_the_original() {
        let original = checkpoint_at(Duration::from_secs(2));
        // Plain field access and a plain struct literal -- exactly what a
        // caller loading a persisted position/byte_offset pair back would
        // do, with no decoder-specific type or constructor involved.
        let rebuilt = Checkpoint {
            position: original.position,
            byte_offset: original.byte_offset,
        };
        let byte_offset = rebuilt.byte_offset as usize;
        let mut decoder = Mbop3Decoder::from_checkpoint(
            std::io::Cursor::new(&VBR_FILE[byte_offset..]),
            rebuilt,
        );
        // Warm up past the reservoir gap, same as a real caller must (see
        // `from_checkpoint`'s doc comment), then confirm playback continues
        // to make sense from here rather than erroring or stalling.
        decoder.seek_forward(Duration::from_millis(250)).unwrap();
        assert!(decoder.position() > original.position);
    }

    #[test]
    fn nearest_before_on_empty_table_is_none() {
        let table = CheckpointTable::new(8);
        assert!(table.nearest_before(Duration::from_secs(1)).is_none());
    }

    #[test]
    fn nearest_before_picks_the_closest_checkpoint_at_or_before_target() {
        let mut table = CheckpointTable::new(8);
        let a = checkpoint_at(Duration::from_secs(1));
        let b = checkpoint_at(Duration::from_secs(3));
        let c = checkpoint_at(Duration::from_secs(6));
        let (pos_a, pos_b, pos_c) = (a.position, b.position, c.position);
        assert!(
            pos_a < pos_b && pos_b < pos_c,
            "fixture/seek assumptions violated: {pos_a:?}, {pos_b:?}, {pos_c:?}"
        );
        table.insert(a);
        table.insert(b);
        table.insert(c);
        assert_eq!(table.len(), 3);

        assert!(table
            .nearest_before(pos_a.saturating_sub(Duration::from_millis(1)))
            .is_none());
        assert_eq!(table.nearest_before(pos_a).unwrap().position, pos_a);
        assert_eq!(
            table.nearest_before(pos_b + Duration::from_millis(1)).unwrap().position,
            pos_b
        );
        assert_eq!(
            table.nearest_before(Duration::from_secs(1_000)).unwrap().position,
            pos_c
        );
    }

    #[test]
    fn insert_evicts_oldest_once_max_checkpoints_is_exceeded() {
        let mut table = CheckpointTable::new(2);
        let a = checkpoint_at(Duration::from_secs(1));
        let b = checkpoint_at(Duration::from_secs(3));
        let c = checkpoint_at(Duration::from_secs(6));
        let (pos_a, pos_b, pos_c) = (a.position, b.position, c.position);
        table.insert(a);
        table.insert(b);
        table.insert(c);

        assert_eq!(table.len(), 2);
        assert!(
            table.nearest_before(pos_a).is_none(),
            "oldest checkpoint should have been evicted"
        );
        assert_eq!(table.nearest_before(pos_b).unwrap().position, pos_b);
        assert_eq!(
            table.nearest_before(Duration::from_secs(1_000)).unwrap().position,
            pos_c
        );
    }

    #[test]
    fn is_empty_reflects_contents() {
        let mut table = CheckpointTable::new(8);
        assert!(table.is_empty());
        table.insert(checkpoint_at(Duration::from_secs(1)));
        assert!(!table.is_empty());
    }
}
