use super::*;
use crate::tests::BySample as _;
use crate::Stop;
use std::time::Duration;

const SINE_WAVE_FILE: &[u8] = include_bytes!("audiocheck.net_sin_1000Hz_0dBFS_0.1s.mp3");

/// ~16s, VBR (frame sizes vary from ~104 to ~835 bytes), synthesized with
/// ffmpeg/libmp3lame from a swept tone with a varying amplitude envelope so
/// the encoder's bit allocation actually varies frame to frame. Used to
/// exercise seeking against a format that has no CBR byte-rate shortcut.
const VBR_FILE: &[u8] = include_bytes!("vbr_sweep_16s.mp3");

#[test]
fn samples_of_test_file1() -> std::io::Result<()> {
    let mut decoder = Mbop3Decoder::new(std::io::Cursor::new(SINE_WAVE_FILE)).by_sample();
    assert_eq!(decoder.sample_rate(), 44100);
    assert_eq!(decoder.channel_count(), 1);
    for _i in 0..2258 {
        // println!("i: {_i}");
        let s = decoder.next_sample().unwrap();
        // println!("s: {s}");
        assert!(s.abs() < 700)
    }
    assert_eq!(decoder.next_sample().unwrap(), 4235); // 2
    assert_eq!(decoder.next_sample().unwrap(), 8784); // 3
    assert_eq!(decoder.next_sample().unwrap(), 12774); // 4
    assert_eq!(decoder.next_sample().unwrap(), 16553); // 5
    assert_eq!(decoder.next_sample().unwrap(), 20398); // 6
    assert_eq!(decoder.next_sample().unwrap(), 23584); // 7
    assert_eq!(decoder.next_sample().unwrap(), 25961); // 8
    assert_eq!(decoder.next_sample().unwrap(), 28080); // 9
    assert_eq!(decoder.next_sample().unwrap(), 29853); // 10
    assert_eq!(decoder.next_sample().unwrap(), 30800); // 11
    assert_eq!(decoder.next_sample().unwrap(), 31010); // 12
    assert_eq!(decoder.next_sample().unwrap(), 30771); // 13
    for _i in 0..4642 {
        // println!("i: {_i}");
        decoder.next_sample().unwrap();
    }
    assert!(matches!(decoder.next_sample(), Err(Stop::Finished)));
    assert!(matches!(decoder.next_sample(), Err(Stop::Finished)));
    Ok(())
}

#[test]
#[cfg(not(debug_assertions))] // rmp3 has a read out of bounds. We need to switch to another decoder
fn samples_of_test_file2() -> std::io::Result<()> {
    const STEREO_FILE: &[u8] = include_bytes!("../../../../test_files/stereo-test.mp3");

    let mut decoder = Mbop3Decoder::new(std::io::Cursor::new(STEREO_FILE)).by_sample();
    assert_eq!(decoder.sample_rate(), 32000);
    assert_eq!(decoder.channel_count(), 2);
    for _i in 0..1_078_272 {
        decoder.next_sample().unwrap();
    }
    assert!(matches!(decoder.next_sample(), Err(Stop::Finished)));
    Ok(())
}

#[test]
fn fill_size_independent() {
    crate::tests::assert_fill_size_independent(
        || Box::new(Mbop3Decoder::new(std::io::Cursor::new(SINE_WAVE_FILE))),
        10000,
    );
}

/// Returns at most 100 bytes per read and every other read is Interrupted.
struct ShortReader {
    inner: std::io::Cursor<&'static [u8]>,
    interrupt: bool,
}

impl std::io::Read for ShortReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.interrupt = !self.interrupt;
        if self.interrupt {
            return Err(std::io::ErrorKind::Interrupted.into());
        }
        let len = buf.len().min(100);
        self.inner.read(&mut buf[..len])
    }
}

#[test]
fn short_reads() {
    let (expected, expected_stops) = crate::tests::collect(
        &mut Mbop3Decoder::new(std::io::Cursor::new(SINE_WAVE_FILE)),
        10000,
        1000,
    );
    let mut decoder = Mbop3Decoder::new(ShortReader {
        inner: std::io::Cursor::new(SINE_WAVE_FILE),
        interrupt: false,
    });
    let (samples, stops) = crate::tests::collect(&mut decoder, 10000, 1000);
    assert_eq!(stops, expected_stops);
    assert_eq!(samples, expected);
}

/// Decodes exactly `n` samples, panicking on any stop other than
/// MetadataChanged (not expected for the mono, single-sample-rate test
/// fixtures used below).
fn decode_n(decoder: &mut Mbop3Decoder<std::io::Cursor<&'static [u8]>>, n: usize) -> Vec<i16> {
    let mut out = vec![0_i16; n];
    let mut written = 0;
    while written < n {
        let filled = decoder.next_samples(&mut out[written..]);
        written += filled.written;
        match filled.stop {
            None | Some(Stop::MetadataChanged) => (),
            Some(other) => panic!("unexpected stop while decoding {n} samples: {other:?}"),
        }
    }
    out
}

#[test]
fn position_is_monotonic_and_reaches_known_duration() {
    let mut decoder = Mbop3Decoder::new(std::io::Cursor::new(VBR_FILE));
    let mut buf = [0_i16; 512];
    let mut previous_position = decoder.position();
    loop {
        let filled = decoder.next_samples(&mut buf);
        let position = decoder.position();
        assert!(
            position >= previous_position,
            "position went backward during ordinary playback: {position:?} < {previous_position:?}"
        );
        previous_position = position;
        match filled.stop {
            None | Some(Stop::MetadataChanged) => (),
            Some(Stop::Finished) => break,
            Some(other) => panic!("unexpected stop: {other:?}"),
        }
    }
    // VBR_FILE is ~16.04s; a generous tolerance avoids flakiness from
    // encoder delay/padding at the edges.
    assert!(
        previous_position > Duration::from_millis(15_500)
            && previous_position < Duration::from_millis(16_500),
        "unexpected final position: {previous_position:?}"
    );
}

// Seeking lands at a frame boundary (mbop3 frames can't be entered
// mid-way), which may be slightly after an arbitrary offset `Duration`.
// So rather than picking an arbitrary sample count as a checkpoint (which
// would generally fall *inside* a frame and can never be reproduced
// exactly by a seek), these tests derive checkpoints from `seek_forward`
// itself: seeking to the same cumulative offset is deterministic, so two
// decoders (or two seeks on the same decoder) that both land on it are
// guaranteed to agree bit-for-bit.

#[test]
fn seek_forward_from_start_is_deterministic() {
    const CHUNK: usize = 3_000;
    let offset = Duration::from_secs(2);

    let mut reference = Mbop3Decoder::new(std::io::Cursor::new(VBR_FILE));
    reference.seek_forward(offset).unwrap();
    let checkpoint = reference.position();
    let expected_chunk = decode_n(&mut reference, CHUNK);

    let mut seeked = Mbop3Decoder::new(std::io::Cursor::new(VBR_FILE));
    seeked.seek_forward(offset).unwrap();
    assert_eq!(seeked.position(), checkpoint);
    let chunk_via_seek = decode_n(&mut seeked, CHUNK);

    assert_eq!(chunk_via_seek, expected_chunk);
}

#[test]
fn seek_forward_in_two_steps_is_consistent() {
    // Note: two hops summing to the same nominal duration as one hop do
    // *not* generally land on the same frame boundary as that one hop --
    // each hop can independently overshoot its own target by up to one
    // frame, and those overshoots compound. That's expected (seeking
    // always lands at or after the requested offset, never before), not a
    // bug, so this doesn't assert hop-splitting is exact. What it does
    // check: splitting a forward seek across two calls scans the same
    // frames in the same order as one call aimed directly at wherever
    // that actually lands, so it doesn't corrupt decoder state relative to
    // a single continuous scan.
    const CHUNK: usize = 3_000;
    let first_step = Duration::from_millis(500);
    let second_step = Duration::from_millis(2_500);

    let mut decoder = Mbop3Decoder::new(std::io::Cursor::new(VBR_FILE));
    decoder.seek_forward(first_step).unwrap();
    decoder.seek_forward(second_step).unwrap();
    let checkpoint = decoder.position();
    let chunk = decode_n(&mut decoder, CHUNK);

    let mut reference = Mbop3Decoder::new(std::io::Cursor::new(VBR_FILE));
    reference.seek_forward(checkpoint).unwrap(); // offset from position 0 == checkpoint
    assert_eq!(reference.position(), checkpoint);
    let expected_chunk = decode_n(&mut reference, CHUNK);

    assert_eq!(chunk, expected_chunk);
}

#[test]
fn seek_forward_bounded_in_many_steps_is_consistent() {
    // A `Duration::ZERO` budget forces the smallest possible step size
    // deterministically (elapsed time is checked only after each frame, so
    // this always does exactly one frame per call) -- the many-small-steps
    // analogue of `seek_forward_in_two_steps_is_consistent` above.
    const CHUNK: usize = 3_000;
    let target_offset = Duration::from_secs(2);

    let mut decoder = Mbop3Decoder::new(std::io::Cursor::new(VBR_FILE));
    let mut steps = 0;
    while decoder.position() < target_offset {
        let remaining = target_offset - decoder.position();
        decoder.seek_forward_bounded(remaining, Duration::ZERO).unwrap();
        steps += 1;
        assert!(steps < 100_000, "seek never converged on target");
    }
    assert!(steps > 1, "test didn't actually exercise multiple steps");
    let checkpoint = decoder.position();
    let chunk = decode_n(&mut decoder, CHUNK);

    let mut reference = Mbop3Decoder::new(std::io::Cursor::new(VBR_FILE));
    reference.seek_forward(checkpoint).unwrap();
    assert_eq!(reference.position(), checkpoint);
    let expected_chunk = decode_n(&mut reference, CHUNK);

    assert_eq!(chunk, expected_chunk);
}

#[test]
fn checkpoint_position_matches_decoder_position() {
    let mut decoder = Mbop3Decoder::new(std::io::Cursor::new(VBR_FILE));
    decoder.seek_forward(Duration::from_secs(2)).unwrap();
    let checkpoint = decoder.checkpoint();
    assert_eq!(checkpoint.position(), decoder.position());
}

// `from_checkpoint` restores no reservoir/MDCT state (that's the whole
// point: a Checkpoint is just a position and a byte offset, cheap to take
// constantly, unlike cloning the ~12 KB decoder). So unlike
// `seek_forward_from_start_is_deterministic`, decoding immediately after
// `from_checkpoint` is *not* expected to match a reference decoder
// bit-for-bit -- the first frame or two may come back with zero samples
// until the reservoir is replenished from data read after the checkpoint.
// What must hold is that decoding resumes *correctly* once past that
// margin, converging to the exact same samples continuous decoding would
// have produced. This is the same resync-by-decoding-and-discarding
// mechanism `seek_forward` itself already relies on, just exercised from a
// cold (freshly constructed) decoder instead of a continuously-running one.

#[test]
fn checkpoint_byte_offset_is_immediately_resumable_without_corruption() {
    // Even with zero margin, from_checkpoint must not panic, get stuck, or
    // desync permanently -- only produce some frames of near-term silence
    // immediately after resuming. Decoding well past the fixture's end
    // confirms the decoder is still healthy and makes normal forward
    // progress despite skipping the original reservoir warm-up.
    let mut source = Mbop3Decoder::new(std::io::Cursor::new(VBR_FILE));
    source.seek_forward(Duration::from_secs(2)).unwrap();
    let crate::Checkpoint::Mp3(checkpoint) = source.checkpoint();
    let byte_offset = checkpoint.byte_offset() as usize;

    let reader = std::io::Cursor::new(&VBR_FILE[byte_offset..]);
    let mut resumed = Mbop3Decoder::from_checkpoint(reader, checkpoint);
    resumed.seek_forward(Duration::from_secs(1_000)).unwrap();
    assert!(resumed.position() > Duration::from_secs(10));
}

#[test]
fn from_checkpoint_converges_to_continuous_decoding_after_a_resync_margin() {
    // Comfortably above the reservoir's worst case: MAX_BITRESERVOIR_BYTES
    // (511) divided by the smallest frame size this VBR fixture produces
    // (~104 bytes) is under 5 frames (~130ms at this fixture's ~26ms
    // frames), so 250ms leaves ample margin even for lower-bitrate content.
    const RESYNC_MARGIN: Duration = Duration::from_millis(250);
    const CHUNK: usize = 3_000;

    // A decoder reconstructed from a checkpoint taken at 2s, with no
    // restored reservoir/MDCT state, warmed up by the same margin via the
    // ordinary seek_forward a caller like Checkpointed::seek_back would
    // already run for the gap between a checkpoint and its real target.
    // `position()` right after construction may already be slightly past
    // `checkpoint.position()` if the eager one-frame-ahead load (same as
    // `new`'s) had to skip a reservoir-unavailable frame first -- that's
    // correct (see `advance_frame`'s nominal-duration crediting), not
    // something this test should assume away, so the real target to
    // compare against is read back from `resumed` itself afterward.
    let mut source = Mbop3Decoder::new(std::io::Cursor::new(VBR_FILE));
    source.seek_forward(Duration::from_secs(2)).unwrap();
    let crate::Checkpoint::Mp3(checkpoint) = source.checkpoint();
    let byte_offset = checkpoint.byte_offset() as usize;

    // A real caller would re-seek a file reader to checkpoint.byte_offset();
    // re-slicing the in-memory fixture from that offset is the equivalent
    // for this reader type. Nothing has read past byte_offset() yet (only
    // `source`'s own fully-decoded frames have, which is exactly what
    // byte_offset() accounts for), so this is a faithful stand-in.
    let reader = std::io::Cursor::new(&VBR_FILE[byte_offset..]);
    let mut resumed = Mbop3Decoder::from_checkpoint(reader, checkpoint);
    resumed.seek_forward(RESYNC_MARGIN).unwrap();
    let resumed_position = resumed.position();
    let resumed_chunk = decode_n(&mut resumed, CHUNK);

    // Ground truth: reaching that exact same position by continuous
    // decoding from the true start of the file, never jumping anywhere, so
    // nothing here is affected by checkpointing at all. If `resumed`'s
    // position-tracking were untrustworthy (e.g. silently undercounting
    // skipped frames), this would land on different content than what
    // `resumed` is actually about to emit, and the chunks would differ.
    let mut reference = Mbop3Decoder::new(std::io::Cursor::new(VBR_FILE));
    reference.seek_forward(resumed_position).unwrap();
    assert_eq!(reference.position(), resumed_position);
    let expected_chunk = decode_n(&mut reference, CHUNK);

    assert_eq!(resumed_chunk, expected_chunk);
}

#[test]
fn seek_past_end_finishes_cleanly() {
    let mut decoder = Mbop3Decoder::new(std::io::Cursor::new(VBR_FILE));
    decoder.seek_forward(Duration::from_secs(1_000)).unwrap();
    assert!(decoder.position() < Duration::from_secs(20));

    let mut buf = [0_i16; 256];
    let filled = decoder.next_samples(&mut buf);
    assert_eq!(filled.written, 0);
    assert!(matches!(filled.stop, Some(Stop::Finished)));
}
