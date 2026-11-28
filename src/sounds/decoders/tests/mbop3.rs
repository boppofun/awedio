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
// mid-way), which may be slightly after an arbitrary target `Duration`.
// So rather than picking an arbitrary sample count as a checkpoint (which
// would generally fall *inside* a frame and can never be reproduced
// exactly by a seek), these tests derive checkpoints from `seek` itself:
// seeking to the same target is deterministic, so two decoders (or two
// seeks on the same decoder) that both land on it are guaranteed to agree
// bit-for-bit.

#[test]
fn seek_forward_from_start_is_deterministic() {
    const CHUNK: usize = 3_000;
    let target = Duration::from_secs(2);

    let mut reference = Mbop3Decoder::new(std::io::Cursor::new(VBR_FILE));
    // The decoder is freshly constructed (position 0), so this exercises
    // the forward, no-rewind scan path.
    reference.seek(target).unwrap();
    let checkpoint = reference.position();
    let expected_chunk = decode_n(&mut reference, CHUNK);

    let mut seeked = Mbop3Decoder::new(std::io::Cursor::new(VBR_FILE));
    seeked.seek(target).unwrap();
    assert_eq!(seeked.position(), checkpoint);
    let chunk_via_seek = decode_n(&mut seeked, CHUNK);

    assert_eq!(chunk_via_seek, expected_chunk);
}

#[test]
fn seek_forward_without_rewind_matches_direct_seek() {
    const CHUNK: usize = 3_000;
    let first_target = Duration::from_millis(500);
    let second_target = Duration::from_secs(3);

    // Reference: seek straight to second_target from a fresh decoder.
    let mut reference = Mbop3Decoder::new(std::io::Cursor::new(VBR_FILE));
    reference.seek(second_target).unwrap();
    let checkpoint = reference.position();
    let expected_chunk = decode_n(&mut reference, CHUNK);

    // Seek to an earlier target first, then forward again to
    // second_target. Since second_target is still ahead of where this
    // lands, the second seek must take the no-rewind continuation path
    // rather than rescanning from the start.
    let mut decoder = Mbop3Decoder::new(std::io::Cursor::new(VBR_FILE));
    decoder.seek(first_target).unwrap();
    assert!(decoder.position() < second_target);
    decoder.seek(second_target).unwrap();
    assert_eq!(decoder.position(), checkpoint);
    let chunk = decode_n(&mut decoder, CHUNK);

    assert_eq!(chunk, expected_chunk);
}

#[test]
fn seek_backward_reproduces_earlier_chunk() {
    const CHUNK: usize = 3_000;
    const FURTHER: usize = 50_000;
    let target = Duration::from_millis(500);

    let mut decoder = Mbop3Decoder::new(std::io::Cursor::new(VBR_FILE));
    decoder.seek(target).unwrap();
    let checkpoint = decoder.position();
    let expected_chunk = decode_n(&mut decoder, CHUNK);

    // Move well past the checkpoint before seeking back to it, so the seek
    // must rewind and rescan from the start.
    decode_n(&mut decoder, FURTHER);
    assert!(decoder.position() > checkpoint);

    decoder.seek(checkpoint).unwrap();
    assert_eq!(decoder.position(), checkpoint);
    let chunk_again = decode_n(&mut decoder, CHUNK);

    assert_eq!(chunk_again, expected_chunk);
}

#[test]
fn seek_past_end_finishes_cleanly() {
    let mut decoder = Mbop3Decoder::new(std::io::Cursor::new(VBR_FILE));
    decoder.seek(Duration::from_secs(1_000)).unwrap();
    assert!(decoder.position() < Duration::from_secs(20));

    let mut buf = [0_i16; 256];
    let filled = decoder.next_samples(&mut buf);
    assert_eq!(filled.written, 0);
    assert!(matches!(filled.stop, Some(Stop::Finished)));
}
