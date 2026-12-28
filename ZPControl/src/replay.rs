//! Live replay data comes only from our own FFmpeg child. Its live Matroska
//! stream has a reusable header, then finite clusters of H.264 and AAC blocks.
//! Read element lengths rather than scanning packet bytes for a magic number.
use crate::capture::Config;
use anyhow::{bail, ensure, Context, Result};
use parking_lot::Mutex;
use std::{
    collections::VecDeque,
    io::{BufRead, BufReader, Read, Write},
    sync::{
        mpsc::{self, Receiver, SyncSender},
        Arc,
    },
    thread,
    time::{Duration, Instant},
};

const MIB: usize = 1024 * 1024;
const MAX_HEADER: usize = MIB;
const MAX_CLUSTER: usize = 16 * MIB;
const MAX_CHUNKS: usize = 200_000;
const SEGMENT: u64 = 0x18538067;
const CLUSTER: u64 = 0x1f43b675;

#[cfg(windows)]
fn available_memory() -> u64 {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut m = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    // SAFETY: m is a properly sized, initialized, writable status structure.
    if unsafe { GlobalMemoryStatusEx(&mut m) } == 0 {
        0
    } else {
        m.ullAvailPhys
    }
}

pub fn budget(cfg: &Config) -> Option<usize> {
    #[cfg(windows)]
    let available = available_memory();
    #[cfg(not(windows))]
    let available = u64::MAX;
    budget_for(cfg, available)
}

fn budget_for(cfg: &Config, available: u64) -> Option<usize> {
    if !cfg.replay {
        return None;
    }
    // Include every AAC track, the preceding keyframe, mux overhead and VBR
    // headroom. Do not preallocate the budget. A save can pin one old window.
    let audio_tracks =
        u64::from(cfg.system) + u64::from(cfg.mic) + cfg.extra_audio.len() as u64;
    let rate = u64::from(cfg.mbps) * 1_000_000 + audio_tracks * 160_000;
    let bytes = (u64::from(cfg.buffer_seconds) + 3) * rate / 8;
    let limit = bytes * 3 / 2 + 8 * MIB as u64;
    (limit <= (512 * MIB as u64).min(available / 6)).then_some(limit as usize)
}

struct Chunk {
    bytes: Vec<u8>,
    video_ms: Option<u64>,
    key: bool,
}

struct Window {
    header: Vec<u8>,
    chunks: VecDeque<Arc<Chunk>>,
    bytes: usize,
    limit: usize,
    keep_ms: u64,
    last_video: Option<(u64, Instant)>,
    failure: Option<String>,
    // While an export is streaming, forward just the encoded packets that
    // were in flight at the keypress. The capture thread never waits for I/O.
    tail: Option<(u64, SyncSender<Arc<Chunk>>)>,
}

impl Window {
    fn new(seconds: u32, limit: usize) -> Self {
        Self {
            header: Vec::new(),
            chunks: VecDeque::new(),
            bytes: 0,
            limit,
            keep_ms: u64::from(seconds) * 1000 + 2250,
            last_video: None,
            failure: None,
            tail: None,
        }
    }

    fn push(&mut self, packet: Chunk) -> Result<()> {
        ensure!(
            packet.bytes.len() <= self.limit,
            "Encoded frame exceeds replay budget."
        );
        if let Some(t) = packet.video_ms {
            ensure!(t < u64::MAX / 1000, "Invalid replay clock.");
            if let Some((prev, _)) = self.last_video {
                ensure!(t > prev, "Unexpected replay video timestamps.");
            } else {
                ensure!(packet.key, "Replay did not start at a keyframe.");
            }
            self.last_video = Some((t, Instant::now()));
        }
        let cutoff = self
            .last_video
            .map_or(0, |(t, _)| t.saturating_sub(self.keep_ms));
        self.bytes += packet.bytes.len();
        let packet = Arc::new(packet);
        if let Some((through, sender)) = self.tail.take() {
            if sender.try_send(packet.clone()).is_ok()
                && packet.video_ms.is_none_or(|t| t < through)
            {
                self.tail = Some((through, sender));
            }
        }
        self.chunks.push_back(packet);
        while let Some(front) = self.chunks.front() {
            if self.bytes <= self.limit
                && self.chunks.len() <= MAX_CHUNKS
                && front.video_ms.is_some_and(|t| t >= cutoff)
            {
                break;
            }
            // Retain audio preceding the first keyframe at initial startup.
            if cutoff == 0 && self.bytes <= self.limit && self.chunks.len() <= MAX_CHUNKS {
                break;
            }
            self.bytes -= self.chunks.pop_front().unwrap().bytes.len();
        }
        Ok(())
    }

    #[cfg(test)]
    fn snapshot(&mut self, seconds: u32, fps: u32, strict: bool) -> Result<Snapshot> {
        self.freeze(seconds, fps, strict, None)
    }

    fn freeze(
        &mut self,
        seconds: u32,
        fps: u32,
        strict: bool,
        press_ms: Option<u64>,
    ) -> Result<Snapshot> {
        if let Some(err) = &self.failure {
            bail!("{err}");
        }
        let (last, arrival) = self
            .last_video
            .context("No video is available for this replay yet.")?;
        ensure!(
            arrival.elapsed() < Duration::from_secs(2),
            "Capture stalled. Restore the window and try again."
        );
        // Round the absolute boundary once. Adding a rounded frame interval
        // to an already rounded 60 Hz PTS can hide the first frame by 1 ms.
        let fps = u64::from(fps);
        let current_frame = (last * fps + 500) / 1000;
        let target_frame = press_ms.map_or(current_frame, |t| {
            (t.min(last + 500) * fps / 1000).max(current_frame)
        });
        let through = (target_frame * 1000 + fps / 2) / fps;
        let end = ((target_frame + 1) * 1000 + fps / 2) / fps;
        let duration = u64::from(seconds) * 1000;
        ensure!(
            !strict || end + 1 >= duration,
            "There isn't enough video for a replay of that length."
        );
        let start = end.saturating_sub(duration);
        let first = self
            .chunks
            .iter()
            .rposition(|c| c.key && c.video_ms.is_some_and(|t| t <= start))
            .context("There isn't enough video in the buffer. Choose a shorter replay.")?;
        // Clusters can carry audio alone, one tick ahead of the keyframe.
        let mut first = first;
        while first > 0 && self.chunks[first - 1].video_ms.is_none() {
            first -= 1;
        }
        let tail = if target_frame > current_frame {
            // At 120 Hz with eight AAC tracks, 650 ms fits in 384 packets.
            // This remains bounded if the child stalls or exits.
            let (send, receive) = mpsc::sync_channel(384);
            self.tail = Some((through, send));
            Some((
                Instant::now() + Duration::from_millis(650),
                Mutex::new(receive),
            ))
        } else {
            None
        };
        Ok(Snapshot {
            tail,
            header: self.header.clone(),
            chunks: self.chunks.range(first..).cloned().collect(),
            start_ms: start,
            duration_ms: end - start,
        })
    }
}

/// References to compressed data stay valid as the capture thread evicts it.
/// Neither writing to FFmpeg nor file I/O requires holding the window lock.
pub struct Snapshot {
    header: Vec<u8>,
    chunks: Vec<Arc<Chunk>>,
    tail: Option<(Instant, Mutex<Receiver<Arc<Chunk>>>)>,
    pub start_ms: u64,
    pub duration_ms: u64,
}

impl Snapshot {
    pub fn write_to(&self, pipe: &mut impl Write) -> std::io::Result<()> {
        pipe.write_all(&self.header)?;
        for chunk in &self.chunks {
            pipe.write_all(&chunk.bytes)?;
        }
        if let Some((deadline, receive)) = &self.tail {
            let channel = receive.lock();
            while let Ok(chunk) =
                channel.recv_timeout(deadline.saturating_duration_since(Instant::now()))
            {
                pipe.write_all(&chunk.bytes)?;
            }
        }
        Ok(())
    }
}

pub struct Buffer(Arc<Mutex<Window>>);

impl Buffer {
    #[cfg(test)]
    pub(crate) fn from_fixture(mut data: &[u8], seconds: u32) -> Result<Self> {
        let window = Mutex::new(Window::new(seconds, 32 * MIB));
        read_stream(&mut data, &window)?;
        Ok(Self(Arc::new(window)))
    }

    pub fn read_from(
        stream: impl Read + Send + 'static,
        seconds: u32,
        limit: usize,
    ) -> Result<Self> {
        let window = Arc::new(Mutex::new(Window::new(seconds, limit)));
        let reader = window.clone();
        thread::Builder::new()
            .name("replay".into())
            .spawn(move || {
                let mut input = BufReader::with_capacity(64 * 1024, stream);
                let result = read_stream(&mut input, &reader);
                reader.lock().tail = None;
                if let Err(e) = result {
                    reader.lock().failure = Some(format!("Couldn't read the replay buffer. {e}"));
                }
            })?;
        Ok(Self(window))
    }

    pub fn ready(&self) -> Result<bool> {
        let w = self.0.lock();
        if let Some(err) = &w.failure {
            bail!("{err}");
        }
        Ok(w.last_video.is_some())
    }

    pub fn at_press(
        &self,
        seconds: u32,
        fps: u32,
        strict: bool,
        press_ms: u64,
    ) -> Result<Snapshot> {
        self.0.lock().freeze(seconds, fps, strict, Some(press_ms))
    }

    #[cfg(test)]
    pub fn snapshot(&self, seconds: u32, fps: u32, strict: bool) -> Result<Snapshot> {
        self.0.lock().snapshot(seconds, fps, strict)
    }
}

// Read one variable-length EBML integer. Keep the marker bit for IDs, and
// distinguish "unknown size" (all value bits set) from a finite length.
fn vint(input: &mut impl Read, id: bool, raw: &mut [u8]) -> Result<(u64, usize)> {
    input.read_exact(&mut raw[..1])?;
    let len = raw[0].leading_zeros() as usize + 1;
    ensure!(len <= if id { 4 } else { 8 }, "Invalid EBML integer.");
    input.read_exact(&mut raw[1..len])?;
    let mut value = u64::from(raw[0]);
    if !id {
        value &= 0xff >> len;
    }
    for &byte in &raw[1..len] {
        value = (value << 8) | u64::from(byte);
    }
    Ok((value, len))
}

fn element(input: &mut impl Read, raw: &mut [u8; 12]) -> Result<(u64, usize, Option<usize>)> {
    let (id, n) = vint(input, true, raw)?;
    let (size, m) = vint(input, false, &mut raw[n..])?;
    let length = if size == (1 << (7 * m)) - 1 {
        None
    } else {
        Some(usize::try_from(size)?)
    };
    Ok((id, n + m, length))
}

fn read_stream(input: &mut impl BufRead, state: &Mutex<Window>) -> Result<()> {
    let mut raw = [0; 12];
    let mut header = Vec::new();
    let mut segment = false;
    let mut running = false;
    while !input.fill_buf()?.is_empty() {
        let (id, n, length) = element(input, &mut raw)?;
        if id == CLUSTER {
            ensure!(segment, "Missing replay segment.");
            let size = length.context("Unbounded replay cluster.")?;
            ensure!(size <= MAX_CLUSTER, "Oversized replay cluster.");
            if !running {
                state.lock().header = std::mem::take(&mut header);
                running = true;
            }
            let mut bytes = vec![0; n + size];
            bytes[..n].copy_from_slice(&raw[..n]);
            input.read_exact(&mut bytes[n..])?;
            let (video_ms, key) = inspect(&bytes[n..])?;
            state.lock().push(Chunk {
                bytes,
                video_ms,
                key,
            })?;
        } else {
            ensure!(!running, "Unexpected element in live replay.");
            let size = if id == SEGMENT {
                ensure!(
                    !segment && length.is_none(),
                    "Expected a live replay stream."
                );
                segment = true;
                0
            } else {
                length.context("Unbounded replay metadata.")?
            };
            ensure!(
                n + header.len() <= MAX_HEADER && size <= MAX_HEADER - n - header.len(),
                "Oversized replay metadata."
            );
            header.extend_from_slice(&raw[..n]);
            let start = header.len();
            header.resize(start + size, 0);
            input.read_exact(&mut header[start..])?;
        }
    }
    ensure!(running, "No encoded video was received.");
    Ok(())
}

fn inspect(mut payload: &[u8]) -> Result<(Option<u64>, bool)> {
    let mut raw = [0; 12];
    let mut timestamp = None;
    let mut video = None;
    let mut key = false;
    while !payload.is_empty() {
        let (id, _, length) = element(&mut payload, &mut raw)?;
        let (data, rest) = payload
            .split_at_checked(length.context("Invalid replay block size.")?)
            .context("Truncated replay block.")?;
        payload = rest;
        match id {
            0xe7 => {
                ensure!((1..=8).contains(&data.len()), "Invalid timestamp.");
                let mut t = [0; 8];
                t[8 - data.len()..].copy_from_slice(data);
                timestamp = Some(i64::from_be_bytes(t));
            }
            // Video is mapped first. With cluster_size_limit=0, each cluster
            // has at most one video frame, sometimes with a preceding AAC block.
            0xa3 if data.first() == Some(&0x81) => {
                ensure!(data.len() >= 5 && video.is_none(), "Invalid video block.");
                let offset = i16::from_be_bytes([data[1], data[2]]);
                let t = timestamp
                    .context("Missing cluster time.")?
                    .checked_add(i64::from(offset))
                    .context("Invalid frame time.")?;
                video = Some(u64::try_from(t)?);
                key = data[3] & 0x80 != 0;
            }
            _ => {}
        }
    }
    Ok((video, key))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn frame(ms: u64) -> Chunk {
        Chunk {
            bytes: ms.to_le_bytes().to_vec(),
            video_ms: Some(ms),
            key: ms % 2000 == 0,
        }
    }

    fn extras(count: usize) -> Vec<crate::capture::AudioDevice> {
        (0..count)
            .map(|index| crate::capture::AudioDevice {
                kind: "input".into(),
                name: index.to_string(),
            })
            .collect()
    }

    fn simple_block(track: u8, key: bool) -> Vec<u8> {
        vec![
            0xa3,
            0x85,
            track,
            0,
            0,
            if key { 0x80 } else { 0 },
            0,
        ]
    }

    fn cluster_body(video: bool) -> Vec<u8> {
        let mut body = vec![0xe7, 0x82, 0, 0];
        for track in 0x82..=0x89 {
            body.extend(simple_block(track, false));
        }
        if video {
            body.extend(simple_block(0x81, true));
        }
        body
    }

    fn cluster(body: &[u8]) -> Vec<u8> {
        let mut bytes = vec![0x1f, 0x43, 0xb6, 0x75, 0x80 | body.len() as u8];
        bytes.extend_from_slice(body);
        bytes
    }

    #[test]
    fn memory_depends_on_actual_retention_audio_and_available_ram() {
        let mut cfg = Config {
            buffer_seconds: 60,
            ..Config::default()
        };
        assert_eq!(budget_for(&cfg, u64::MAX), None);
        cfg.replay = true;
        assert_eq!(budget_for(&cfg, 64 * MIB as u64), None);
        let one = budget_for(&cfg, u64::MAX).unwrap();
        cfg.mic = true;
        let two = budget_for(&cfg, u64::MAX).unwrap();
        assert!(one < two && two < 180 * MIB);
        cfg.buffer_seconds = 300;
        cfg.mbps = 100;
        assert_eq!(budget_for(&cfg, u64::MAX), None);
        cfg.mbps = 2;
        assert!(budget_for(&cfg, u64::MAX).is_some());
    }

    #[test]
    fn budget_counts_extra_audio_without_system_or_mic() {
        let mut cfg = Config {
            replay: true,
            buffer_seconds: 60,
            system: false,
            mic: false,
            ..Config::default()
        };
        let mbps = u64::from(cfg.mbps);
        let seconds = u64::from(cfg.buffer_seconds) + 3;
        let expected = |tracks: u64| {
            let bytes = seconds * (mbps * 1_000_000 + tracks * 160_000) / 8;
            (bytes * 3 / 2 + 8 * MIB as u64) as usize
        };
        cfg.extra_audio = extras(2);
        let two = budget_for(&cfg, u64::MAX).unwrap();
        cfg.extra_audio = extras(8);
        let eight = budget_for(&cfg, u64::MAX).unwrap();
        assert_eq!(two, expected(2));
        assert_eq!(eight, expected(8));
        assert!(two < eight);
    }

    #[test]
    fn window_retains_chunks_beyond_the_old_limit() -> Result<()> {
        let mut w = Window::new(300, MIB);
        for _ in 0..100_000 {
            w.push(Chunk {
                bytes: Vec::new(),
                video_ms: None,
                key: false,
            })?;
        }
        assert_eq!(w.chunks.len(), 100_000);
        w.push(Chunk {
            bytes: Vec::new(),
            video_ms: None,
            key: false,
        })?;
        assert_eq!(w.chunks.len(), 100_001);
        Ok(())
    }

    #[test]
    fn window_is_bounded_and_eviction_cannot_modify_a_save_in_progress() -> Result<()> {
        let mut w = Window::new(6, MIB);
        w.header = b"head".to_vec();
        for t in (0..9110).step_by(10) {
            w.push(frame(t))?;
        }
        let snap = w.snapshot(6, 100, true)?;
        assert_eq!((snap.start_ms, snap.duration_ms), (3110, 6000));
        assert_eq!(snap.chunks[0].video_ms, Some(2000));
        assert!(snap.chunks[0].key);
        assert!(Arc::ptr_eq(
            &snap.chunks[0],
            w.chunks.iter().find(|c| c.video_ms == Some(2000)).unwrap()
        ));
        let mut original = vec![];
        snap.write_to(&mut original)?;
        for t in (9110..80_000).step_by(10) {
            w.push(frame(t))?;
        }
        let mut copy = vec![];
        snap.write_to(&mut copy)?;
        assert_eq!(original, copy);
        assert!(w.bytes <= 826 * 8);
        assert!(w.chunks.front().unwrap().video_ms.unwrap() > 71_000);
        assert_eq!(w.snapshot(6, 100, true)?.start_ms, 74_000);
        Ok(())
    }

    #[test]
    fn incomplete_overflowing_or_stalled_replays_are_never_shared_as_complete() -> Result<()> {
        let mut w = Window::new(30, 8 * 50);
        assert!(w.snapshot(1, 100, false).is_err());
        assert!(w.push(frame(1000)).is_err());
        w.push(frame(0))?;
        assert!(w.snapshot(15, 100, true).is_err());
        assert_eq!(w.snapshot(15, 100, false)?.duration_ms, 10);
        assert!(w.push(frame(0)).is_err());
        for t in (10..2010).step_by(10) {
            w.push(frame(t))?;
        }
        assert_eq!(w.bytes, 8 * 50);
        assert!(w.snapshot(1, 100, true).is_err());
        w.last_video.as_mut().unwrap().1 -= Duration::from_secs(5);
        assert!(w.snapshot(15, 100, false).is_err());
        Ok(())
    }

    #[test]
    fn reads_signed_times_and_does_not_split_on_compressed_payload_bytes() -> Result<()> {
        let mut d = vec![0x18, 0x53, 0x80, 0x67, 0xff];
        let body = [
            0xe7, 0x82, 0x0f, 0xaa, 0xa3, 0x85, 0x82, 0, 0, 0x80, 1, 0xa3, 0x88, 0x81, 0xff, 0xf6,
            0x80, 0x1f, 0x43, 0xb6, 0x75,
        ];
        d.extend([0x1f, 0x43, 0xb6, 0x75, 0x80 | body.len() as u8]);
        d.extend(body);
        let state = Mutex::new(Window::new(5, MIB));
        read_stream(&mut BufReader::with_capacity(1, Cursor::new(&d)), &state)?;
        let w = state.lock();
        assert_eq!(w.header, d[..5]);
        assert_eq!(w.chunks.len(), 1);
        assert_eq!(w.chunks[0].video_ms, Some(4000));
        assert!(w.chunks[0].key);
        Ok(())
    }

    #[test]
    fn reads_eight_audio_tracks_and_retains_audio_before_keyframe() -> Result<()> {
        let audio = cluster_body(false);
        let mixed = cluster_body(true);
        assert_eq!(inspect(&audio)?, (None, false));
        assert_eq!(inspect(&mixed)?, (Some(0), true));
        let mut data = vec![0x18, 0x53, 0x80, 0x67, 0xff];
        data.extend(cluster(&audio));
        data.extend(cluster(&mixed));
        let state = Mutex::new(Window::new(5, MIB));
        read_stream(
            &mut BufReader::with_capacity(1, Cursor::new(&data)),
            &state,
        )?;
        let mut w = state.lock();
        assert_eq!(w.chunks.len(), 2);
        assert_eq!(w.chunks[0].video_ms, None);
        assert_eq!(w.chunks[1].video_ms, Some(0));
        assert!(w.chunks[1].key);
        let snap = w.snapshot(1, 120, false)?;
        assert_eq!(snap.chunks.len(), 2);
        assert!(snap.chunks[0].video_ms.is_none());
        assert_eq!(snap.chunks[1].video_ms, Some(0));
        Ok(())
    }

    #[test]
    fn forwards_only_frames_through_the_press_even_if_export_is_slow() -> Result<()> {
        let mut w = Window::new(1, MIB);
        for t in (0..1900).step_by(10) {
            w.push(frame(t))?;
        }
        let snap = w.freeze(1, 100, true, Some(2059))?;
        assert_eq!((snap.start_ms, snap.duration_ms), (1060, 1000));
        for t in (1900..10000).step_by(10) {
            w.push(frame(t))?;
        }
        assert!(w.tail.is_none());
        let mut result = Vec::new();
        snap.write_to(&mut result)?;
        assert_eq!(result.len(), 206 * 8);
        assert!(result.ends_with(&2050u64.to_le_bytes()));
        Ok(())
    }

    #[test]
    fn tail_forwards_mixed_packets_beyond_the_old_queue_capacity() -> Result<()> {
        let mut w = Window::new(1, MIB);
        w.push(frame(0))?;
        let snap = w.freeze(1, 120, false, Some(500))?;
        let mut expected = vec![0];
        let mut sequence = 1_u64;
        for t in 1..=32_u64 {
            for _ in 0..8 {
                expected.push(sequence);
                w.push(Chunk {
                    bytes: sequence.to_le_bytes().to_vec(),
                    video_ms: None,
                    key: false,
                })?;
                sequence += 1;
            }
            expected.push(sequence);
            w.push(Chunk {
                bytes: sequence.to_le_bytes().to_vec(),
                video_ms: Some(t),
                key: false,
            })?;
            sequence += 1;
        }
        expected.push(sequence);
        w.push(Chunk {
            bytes: sequence.to_le_bytes().to_vec(),
            video_ms: Some(500),
            key: false,
        })?;
        assert!(w.tail.is_none());
        let mut result = Vec::new();
        snap.write_to(&mut result)?;
        assert_eq!(result.len(), expected.len() * 8);
        let actual = result
            .chunks_exact(8)
            .map(|bytes| u64::from_le_bytes(bytes.try_into().unwrap()))
            .collect::<Vec<_>>();
        assert_eq!(actual, expected);
        Ok(())
    }

    #[test]
    fn start_matches_an_actual_frame_for_every_supported_cadence() -> Result<()> {
        for fps in [24_u32, 30, 60, 90, 120] {
            let mut w = Window::new(1, MIB);
            for n in 0..fps * 4 {
                let t = u64::from((n * 1000 + fps / 2) / fps);
                w.push(frame(t))?;
                if n >= fps {
                    let s = w.snapshot(1, fps, true)?;
                    let first = s
                        .chunks
                        .iter()
                        .position(|c| c.video_ms == Some(s.start_ms))
                        .unwrap();
                    assert_eq!(s.chunks.len() - first, fps as usize);
                }
            }
        }
        Ok(())
    }

    #[test]
    fn rejects_invalid_truncated_and_unbounded_input() {
        for d in [
            vec![],
            vec![0],
            vec![0x81, 0xff],
            vec![0x81, 0x86, 1],
            vec![0x81, 0x10, 0x20, 0, 0],
            vec![0x18, 0x53, 0x80, 0x67, 0xff, 0x1f, 0x43, 0xb6, 0x75, 0xff],
            vec![
                0x18, 0x53, 0x80, 0x67, 0xff, 0x1f, 0x43, 0xb6, 0x75, 0x11, 1, 1, 1,
            ],
            vec![
                0x18, 0x53, 0x80, 0x67, 0xff, 0x1f, 0x43, 0xb6, 0x75, 0x84, 0x81,
            ],
        ] {
            assert!(read_stream(&mut Cursor::new(d), &Mutex::new(Window::new(6, MIB))).is_err());
        }
        assert!(inspect(&[0xa3, 0x82, 0x81, 0]).is_err());
        assert!(inspect(&[0xe7, 0x80]).is_err());
        assert!(inspect(&[0xe7, 0x82, 0]).is_err());
    }
}
