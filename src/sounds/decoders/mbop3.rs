use crate::{Filled, Sound, Stop};
use std::io::Read;
use std::time::{Duration, Instant};

// Enough for a single frame (maybe not for free format)
const INPUT_BUFFER_SIZE: usize = 2048;

/// Decoder for the MP3 format using mbop3.
pub struct Mbop3Decoder<R>
where
    R: Read + Send,
{
    reader: R,
    decoder: Box<mbop3::Decoder>,
    sample_rate: u32,
    channel_count: u16,
    input_buffer: Box<[u8; INPUT_BUFFER_SIZE]>,
    /// How many bytes of input_buffer is actually data vs just capacity
    input_buffer_data_len: usize,
    output_buffer: Box<[i16; mbop3::MAX_SAMPLES_PER_FRAME]>,
    /// How many samples are actually populated in output_buffer vs just
    /// capacity
    output_buffer_data_len: usize,
    output_buffer_next_out_idx: usize,
    metadata_changed: bool,
    /// Position of the next sample [next_samples][Sound::next_samples]
    /// will return. Advanced sample-by-sample as output_buffer is drained
    /// during normal playback, and frame-by-frame while fast-scanning
    /// (discarding whole frames at once) during
    /// [Mbop3Decoder::seek_forward]. This is exact regardless of CBR/VBR
    /// since it comes from real decoded frames, not an estimate.
    position: Duration,
}

impl<R> Mbop3Decoder<R>
where
    R: Read + Send,
{
    /// Attempts to decode the data as MP3.
    pub fn new(data: R) -> Mbop3Decoder<R> {
        let mut decoder = Mbop3Decoder {
            decoder: mbop3::Decoder::new_boxed(),
            reader: data,
            sample_rate: 1000,
            channel_count: 1,
            input_buffer: vec![0_u8; INPUT_BUFFER_SIZE].try_into().unwrap(),
            input_buffer_data_len: 0,
            output_buffer: vec![0_i16; mbop3::MAX_SAMPLES_PER_FRAME]
                .try_into()
                .unwrap(),
            output_buffer_data_len: 0,
            output_buffer_next_out_idx: 0,
            metadata_changed: false,
            position: Duration::ZERO,
        };
        // Load the frame first so the channel_count and sample rate are set
        // appropriately
        if let Ok(true) = decoder.load_next_frame() {
            // Metadata hasn't changed since this is the first load.
            decoder.metadata_changed = false;
        };
        // If there is an error reading we will let it happen again on the first
        // next_samples call
        decoder
    }

    /// The decoder's current playback position, accumulated exactly from
    /// decoded frames' sample counts and sample rates. This is accurate
    /// regardless of whether the file is CBR or VBR, unlike a
    /// bitrate-based estimate.
    pub fn position(&self) -> Duration {
        self.position
    }

    /// Seek forward by `offset` from the current position.
    ///
    /// There is no seek backward (yet): it would need the reader to
    /// support `std::io::Seek` to rewind, which not every reader can (e.g.
    /// the firmware's prefetching reader only ever streams forward from
    /// whatever has already been read ahead of playback). Seeking forward
    /// needs no such capability: mbop3 has no Xing/VBRI seek table either,
    /// so this is implemented by decoding (and discarding the samples of)
    /// every intervening frame through the ordinary `Read` interface until
    /// `offset` has been covered, then resuming normal decoding from
    /// exactly that point. Because this never jumps to an arbitrary byte
    /// offset blind, the bit reservoir and MDCT overlap state stay valid
    /// the whole time and there is no VBR estimation error. Frames must be
    /// *fully* decoded even though their samples are discarded, not just
    /// parsed, to keep that state correct -- see `advance_frame`.
    ///
    /// If `offset` reaches or passes the end of the stream, this seeks to
    /// the end and the next read will return `Stop::Finished`.
    pub fn seek_forward(&mut self, offset: Duration) -> Result<(), crate::Error> {
        self.seek_forward_bounded(offset, Duration::MAX)
    }

    /// Like [seek_forward][Self::seek_forward], but spends at most around
    /// `max_time` before returning, even if `offset` hasn't been fully
    /// covered yet.
    ///
    /// If `position()` is still short of the original target afterward,
    /// call again with the remaining offset (recomputed from `position()`,
    /// same as any `seek_forward` retry after a transient error) to keep
    /// going. Splitting a seek across any number of bounded calls converges
    /// to exactly the same state as one unbounded call to `seek_forward`
    /// (see `seek_forward_in_two_steps_is_consistent` and
    /// `seek_forward_bounded_in_many_steps_is_consistent`), since this is
    /// the same scan, just allowed to pause between frames.
    ///
    /// This exists so a caller on a real-time thread (e.g. the firmware's
    /// `Prefetched`) can avoid blocking for however long an arbitrarily
    /// large seek takes, by capping each call's work and retrying from its
    /// own per-batch callback instead. `max_time` is checked between
    /// frames, not during one, so a single frame whose own decode cost
    /// exceeds `max_time` still overshoots by that frame's cost -- on
    /// variable-bitrate content a frame count bound overshoots by however
    /// many frames the batch covers, which is worse the larger the batch,
    /// while this overshoots by at most one frame regardless of batch size
    /// (see `Sound::seek_forward_bounded`'s doc comment).
    pub fn seek_forward_bounded(
        &mut self,
        offset: Duration,
        max_time: Duration,
    ) -> Result<(), crate::Error> {
        // `offset` is relative to the position as of this call, so compute
        // the target before anything below can advance `position`.
        let target = self.position + offset;

        // Whatever is buffered in output_buffer but not yet returned to a
        // caller is from before this seek and must not be returned out of
        // order, so it's discarded -- but its remaining duration must be
        // credited to `position` first, or `position` would fall out of
        // sync with how far the reader has actually progressed (this
        // matters right after construction, which eagerly decodes one
        // frame ahead of position 0; see `new`). This can by itself already
        // reach or pass `target`, in which case the scan below is a no-op.
        let unplayed_samples = self.output_buffer_data_len - self.output_buffer_next_out_idx;
        if unplayed_samples > 0 {
            let channel_frames = unplayed_samples as f64 / self.channel_count.max(1) as f64;
            self.position += Duration::from_secs_f64(channel_frames / self.sample_rate as f64);
        }
        self.output_buffer_data_len = 0;
        self.output_buffer_next_out_idx = 0;

        // At least one frame is always processed below (if `position` hasn't
        // already reached `target`), even for `max_time == Duration::ZERO`:
        // elapsed time is checked only *after* each frame, so this always
        // makes forward progress instead of potentially never advancing at
        // all.
        let start = Instant::now();
        while self.position < target {
            let Some((samples, info)) = self.advance_frame()? else {
                break; // Reached end of stream before target.
            };
            if samples > 0 {
                self.position += Duration::from_secs_f64(samples as f64 / info.hz as f64);
                // Keep metadata in sync in case it changes partway through
                // the scanned region; unlike load_next_frame this doesn't
                // need to flag Stop::MetadataChanged since nothing is
                // being returned to a caller here.
                self.channel_count = info.channels as u16;
                self.sample_rate = info.hz as u32;
            }
            if start.elapsed() >= max_time {
                break;
            }
        }

        Ok(())
    }
}

impl<R> Sound for Mbop3Decoder<R>
where
    R: Read + Send,
{
    fn channel_count(&self) -> u16 {
        self.channel_count
    }

    fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// An IoError from the reader (e.g. WouldBlock) is returned as a
    /// Stop::Error and decoding can continue by calling next_samples again.
    fn next_samples(&mut self, buf: &mut [i16]) -> Filled {
        let mut written = 0;
        loop {
            if self.metadata_changed {
                self.metadata_changed = false;
                return Filled::stopped(written, Stop::MetadataChanged);
            }
            let available =
                &self.output_buffer[self.output_buffer_next_out_idx..self.output_buffer_data_len];
            let to_copy = available.len().min(buf.len() - written);
            buf[written..written + to_copy].copy_from_slice(&available[..to_copy]);
            written += to_copy;
            self.output_buffer_next_out_idx += to_copy;
            if to_copy > 0 {
                let channel_frames = to_copy as f64 / self.channel_count.max(1) as f64;
                self.position += Duration::from_secs_f64(channel_frames / self.sample_rate as f64);
            }
            if written == buf.len() {
                return Filled::all(written);
            }
            match self.load_next_frame() {
                Ok(true) => (),
                Ok(false) => return Filled::stopped(written, Stop::Finished),
                Err(e) => return Filled::stopped(written, Stop::Error(e.into())),
            }
        }
    }

    fn on_start_of_batch(&mut self) {}

    fn seek_forward(&mut self, offset: Duration) -> Result<(), crate::Error> {
        Mbop3Decoder::seek_forward(self, offset)
    }

    fn seek_forward_bounded(
        &mut self,
        offset: Duration,
        max_time: Duration,
    ) -> Result<(), crate::Error> {
        Mbop3Decoder::seek_forward_bounded(self, offset, max_time)
    }

    fn position(&self) -> Duration {
        Mbop3Decoder::position(self)
    }
}

impl<R> Mbop3Decoder<R>
where
    R: Read + Send,
{
    /// Reads, decodes, and consumes exactly one frame from the input
    /// buffer (refilling it first if needed), writing its samples to
    /// `output_buffer`.
    ///
    /// This always fully decodes the frame (rather than using mbop3's
    /// cheaper "parse only" mode, passing `pcm: None`) even when the
    /// samples are about to be discarded by a seek's scan: `decode_frame`
    /// returns early when `pcm` is `None`, before it touches the bit
    /// reservoir / MDCT overlap state at all (see `mbop3::Decoder::
    /// decode_frame`), so skipping frames that way would silently corrupt
    /// decoding once real output resumes.
    ///
    /// Returns `Ok(None)` at end of stream (mirrors mbop3's `frame_bytes
    /// == 0`). Otherwise returns the decoded sample count (0 if this frame
    /// produced none, e.g. its bit reservoir reference wasn't available
    /// yet) along with the frame info.
    fn advance_frame(&mut self) -> std::io::Result<Option<(usize, mbop3::FrameInfo)>> {
        self.fill_input_buffer()?;

        let (samples, info) = self.decoder.decode_frame::<i16>(
            &self.input_buffer[0..self.input_buffer_data_len],
            Some(&mut *self.output_buffer),
        );
        if info.frame_bytes == 0 {
            return Ok(None);
        }
        let input_bytes_to_skip = info.frame_bytes as usize;

        self.input_buffer
            .copy_within(input_bytes_to_skip..self.input_buffer_data_len, 0);
        self.input_buffer_data_len -= input_bytes_to_skip;

        Ok(Some((samples, info)))
    }

    fn load_next_frame(&mut self) -> std::io::Result<bool> {
        loop {
            let Some((samples, info)) = self.advance_frame()? else {
                return Ok(false);
            };
            if samples > 0 {
                let channels = info.channels as u16;
                let sample_rate = info.hz as u32;
                self.output_buffer_data_len = samples * channels as usize;
                self.output_buffer_next_out_idx = 0;
                if self.sample_rate != sample_rate {
                    self.metadata_changed = true;
                    self.sample_rate = sample_rate;
                }
                if self.channel_count != channels {
                    self.metadata_changed = true;
                    self.channel_count = channels;
                }
                return Ok(true);
            }
            // otherwise loop around and try again
        }
    }

    /// Fill the input buffer until it is full or the end of the reader is
    /// reached. A single read might return fewer bytes than a frame.
    fn fill_input_buffer(&mut self) -> std::io::Result<()> {
        while self.input_buffer_data_len < self.input_buffer.len() {
            let read_to: &mut [u8] = &mut self.input_buffer[self.input_buffer_data_len..];
            match self.reader.read(read_to) {
                Ok(0) => break,
                Ok(num_read) => self.input_buffer_data_len += num_read,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => (),
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "./tests/mbop3.rs"]
mod tests;
