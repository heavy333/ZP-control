//! WASAPI loopback and microphone are kept separate through the capture file.
use crate::media::{cancelled, Cancel};
use anyhow::{bail, ensure, Context, Result};
use cpal::{
    traits::{DeviceTrait, HostTrait, StreamTrait},
    SampleFormat, Stream,
};
use parking_lot::Mutex;
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    io::Write,
    mem::{size_of, ManuallyDrop},
    process::ChildStdin,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread,
    time::{Duration, Instant},
};
use win_api::{
    core::{Interface, Ref},
    Win32::{
        Media::Audio::{
            ActivateAudioInterfaceAsync, IActivateAudioInterfaceAsyncOperation,
            IActivateAudioInterfaceCompletionHandler, IActivateAudioInterfaceCompletionHandler_Impl,
            IAudioCaptureClient, IAudioClient, AUDIOCLIENT_ACTIVATION_PARAMS,
            AUDIOCLIENT_ACTIVATION_PARAMS_0, AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
            AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS, AUDCLNT_BUFFERFLAGS_SILENT,
            AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
            AUDCLNT_STREAMFLAGS_LOOPBACK, PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
            VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK, WAVEFORMATEX, WAVE_FORMAT_PCM,
        },
        System::{
            Com::{
                CoInitializeEx, CoUninitialize, BLOB, COINIT_MULTITHREADED,
                StructuredStorage::{PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0},
            },
            Variant::VT_BLOB,
        },
    },
};
use windows_core::{HRESULT, IUnknown};
type Frames = Arc<Mutex<VecDeque<[i16; 2]>>>;
enum Source {
    Cpal { _stream: Stream },
    Process(ProcessCapture),
}
struct Input {
    source: Source,
    queue: Frames,
    failed: Arc<AtomicBool>,
    step: f64,
    phase: f64,
}
fn named_devices(
    devices: impl Iterator<Item = cpal::Device>,
) -> Result<Vec<(String, cpal::Device)>> {
    Ok(devices
        .filter_map(|device| {
            let name = device.name().ok()?;
            (!name.is_empty()).then_some((name, device))
        })
        .collect())
}

fn selectable_names<T>(devices: &[(String, T)]) -> Vec<String> {
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for (name, _) in devices {
        *counts.entry(name.as_str()).or_default() += 1;
    }
    counts
        .into_iter()
        .filter(|(name, count)| !name.is_empty() && *count == 1)
        .map(|(name, _)| name.to_owned())
        .collect()
}

fn device_index<T>(
    devices: &[(String, T)],
    requested: &str,
    direction: &str,
) -> Result<usize> {
    let mut matches = devices
        .iter()
        .enumerate()
        .filter(|(_, (name, _))| name.as_str() == requested);
    let Some((index, _)) = matches.next() else {
        bail!("The selected audio {direction} device is unavailable. Refresh the device list and choose it again.");
    };
    if matches.next().is_some() {
        bail!("The selected audio {direction} device name is ambiguous. Rename it in Windows Sound settings or choose another device.");
    }
    Ok(index)
}

#[cfg(test)]
fn exact_device<T>(
    mut devices: Vec<(String, T)>,
    requested: &str,
    direction: &str,
) -> Result<T> {
    let index = device_index(&devices, requested, direction)?;
    Ok(devices.swap_remove(index).1)
}

fn take_exact_device<T>(
    devices: &mut Vec<(String, T)>,
    requested: &str,
    direction: &str,
) -> Result<(String, T)> {
    let index = device_index(devices, requested, direction)?;
    Ok(devices.swap_remove(index))
}

pub fn devices() -> Result<serde_json::Value> {
    let host = cpal::default_host();
    let inputs = named_devices(host.input_devices()?)?;
    let outputs = named_devices(host.output_devices()?)?;
    Ok(serde_json::json!({
        "inputs": selectable_names(&inputs),
        "outputs": selectable_names(&outputs),
    }))
}

impl Input {
    fn open(loopback: bool, device: cpal::Device) -> Result<Self> {
        let config = if loopback {
            device.default_output_config()?
        } else {
            device.default_input_config()?
        };
        let channels = config.channels() as usize;
        let rate = config.sample_rate().0;
        let queue: Frames = Default::default();
        let failed = Arc::new(AtomicBool::new(false));
        let err = failed.clone();
        let on_error = move |_: cpal::StreamError| {
            err.store(true, Ordering::Relaxed);
        };
        let buffer = queue.clone();
        macro_rules! callback {
            ($ty:ty,$to:expr) => {{
                move |samples: &[$ty], _: &cpal::InputCallbackInfo| {
                    let mut buf = buffer.lock();
                    for s in samples.chunks_exact(channels) {
                        let left = ($to)(s[0]);
                        let right = if channels > 1 { ($to)(s[1]) } else { left };
                        buf.push_back([left, right]);
                    }
                    let over = buf.len().saturating_sub(rate as usize / 3);
                    buf.drain(..over);
                }
            }};
        }
        let stream = match config.sample_format() {
            SampleFormat::F32 => device.build_input_stream(
                &config.config(),
                callback!(f32, |f: f32| (f * 32767.) as i16),
                on_error,
                None,
            )?,
            SampleFormat::I16 => device.build_input_stream(
                &config.config(),
                callback!(i16, |v: i16| v),
                on_error,
                None,
            )?,
            SampleFormat::I32 => device.build_input_stream(
                &config.config(),
                callback!(i32, |v: i32| (v >> 16) as i16),
                on_error,
                None,
            )?,
            SampleFormat::U16 => device.build_input_stream(
                &config.config(),
                callback!(u16, |v: u16| (v as i32 - 32768) as i16),
                on_error,
                None,
            )?,
            _ => bail!(
                "ZP control can't use this audio format. Try 16-bit audio in Windows Sound settings."
            ),
        };
        stream.play()?;
        Ok(Self {
            source: Source::Cpal { _stream: stream },
            queue,
            failed,
            step: rate as f64 / 48000.,
            phase: 0.,
        })
    }
    fn open_process(pid: u32) -> Result<Self> {
        let process = ProcessCapture::open(pid)?;
        Ok(Self {
            source: Source::Process(process),
            queue: Default::default(),
            failed: Arc::new(AtomicBool::new(false)),
            step: 1.,
            phase: 0.,
        })
    }
    fn block(&mut self, out: &mut [[i16; 2]; 480]) -> Result<()> {
        if let Source::Process(process) = &mut self.source {
            process.poll(&self.queue)?;
        }
        let mut q = self.queue.lock();
        for frame in out {
            let a = q.front().copied().unwrap_or_default();
            let b = q.get(1).copied().unwrap_or(a);
            for c in 0..2 {
                frame[c] = (a[c] as f64 + (b[c] as f64 - a[c] as f64) * self.phase) as i16
            }
            self.phase += self.step;
            while self.phase >= 1. {
                q.pop_front();
                self.phase -= 1.
            }
        }
        Ok(())
    }
}

// CoUninitialize must run on the same thread as the matching CoInitializeEx.
struct ComApartment(std::marker::PhantomData<*mut ()>);
impl ComApartment {
    fn new() -> Result<Self> {
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok() }
            .context("Windows couldn't initialize game audio")?;
        Ok(Self(std::marker::PhantomData))
    }
}
impl Drop for ComApartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() }
    }
}

#[win_api::core::implement(IActivateAudioInterfaceCompletionHandler)]
struct Handler {
    completed: std::sync::mpsc::Sender<()>,
}
#[allow(non_snake_case)]
impl IActivateAudioInterfaceCompletionHandler_Impl for Handler_Impl {
    fn ActivateCompleted(
        &self,
        _: Ref<IActivateAudioInterfaceAsyncOperation>,
    ) -> win_api::core::Result<()> {
        let _ = self.completed.send(());
        Ok(())
    }
}

struct ProcessCapture {
    // Release the capture interface before its client.
    capture: IAudioCaptureClient,
    client: IAudioClient,
}
impl ProcessCapture {
    fn open(pid: u32) -> Result<Self> {
        let mut params = AUDIOCLIENT_ACTIVATION_PARAMS {
            ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
            Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
                ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                    TargetProcessId: pid,
                    ProcessLoopbackMode: PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
                },
            },
        };
        // The activation blob points at stack memory. Neither PROPVARIANT layer may clear it.
        let mut inner: ManuallyDrop<PROPVARIANT_0_0> =
            ManuallyDrop::new(unsafe { std::mem::zeroed() });
        inner.vt = VT_BLOB;
        inner.Anonymous.blob = BLOB {
            cbSize: size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>() as u32,
            pBlobData: &mut params as *mut _ as *mut u8,
        };
        let variant = ManuallyDrop::new(PROPVARIANT {
            Anonymous: PROPVARIANT_0 { Anonymous: inner },
        });
        let (completed, rx) = std::sync::mpsc::channel();
        let handler: IActivateAudioInterfaceCompletionHandler = Handler { completed }.into();
        let async_op: IActivateAudioInterfaceAsyncOperation = unsafe {
            ActivateAudioInterfaceAsync(
                VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
                &IAudioClient::IID,
                Some(&*variant),
                &handler,
            )
        }
        .context("Windows couldn't open game audio. Game audio only needs Windows build 20348 or later.")?;
        rx.recv_timeout(Duration::from_secs(5))
            .context("Windows took too long to start game audio. Try again.")?;
        let mut hr = HRESULT(0);
        let mut activated: Option<IUnknown> = None;
        unsafe { async_op.GetActivateResult(&mut hr, &mut activated) }
            .context("Windows couldn't start game audio. Select the game window again.")?;
        hr.ok()
            .context("Windows couldn't start game audio. Game audio only needs Windows build 20348 or later.")?;
        let client = activated
            .context("Windows didn't provide game audio. Check that the game is still running.")?
            .cast::<IAudioClient>()
            .context("ZP control couldn't use the game's audio. Select the game window again.")?;
        let format = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_PCM as u16,
            nChannels: 2,
            nSamplesPerSec: 48_000,
            nAvgBytesPerSec: 48_000 * 4,
            nBlockAlign: 4,
            wBitsPerSample: 16,
            cbSize: 0,
        };
        unsafe {
            client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
                1_000_000,
                0,
                &format,
                None,
            )
        }
        .context("Windows couldn't set up game audio. Check your Windows Sound settings.")?;
        let capture = unsafe { client.GetService::<IAudioCaptureClient>() }
            .context("ZP control couldn't access game audio. Select the game window again.")?;
        let result = Self { capture, client };
        unsafe { result.client.Start() }.context("Couldn't record game audio. Check that the game is still running.")?;
        Ok(result)
    }

    fn poll(&self, queue: &Frames) -> Result<()> {
        let mut q = queue.lock();
        loop {
            let available = unsafe { self.capture.GetNextPacketSize()? };
            if available == 0 {
                break;
            }
            let mut data = std::ptr::null_mut();
            let mut frames = 0;
            let mut flags = 0;
            unsafe {
                self.capture
                    .GetBuffer(&mut data, &mut frames, &mut flags, None, None)?
            };
            if frames == 0 {
                // WASAPI can report an empty buffer without handing out a packet.
                break;
            }
            if flags & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32) != 0 {
                q.extend(std::iter::repeat([0, 0]).take(frames as usize));
            } else {
                let pcm = data.cast::<[i16; 2]>();
                if pcm.is_null()
                    || !pcm.is_aligned()
                    || frames as usize > isize::MAX as usize / size_of::<[i16; 2]>()
                {
                    unsafe { self.capture.ReleaseBuffer(frames)? };
                    bail!("ZP control couldn't read the game's audio. Try recording again.");
                }
                // The client requested stereo PCM16. WASAPI owns these frames until release.
                let samples = unsafe { std::slice::from_raw_parts(pcm, frames as usize) };
                q.extend(samples.iter().copied());
            }
            unsafe { self.capture.ReleaseBuffer(frames)? };
            let over = q.len().saturating_sub(16_000);
            q.drain(..over);
        }
        Ok(())
    }
}
impl Drop for ProcessCapture {
    fn drop(&mut self) {
        unsafe {
            let _ = self.client.Stop();
        }
    }
}

fn validate_audio_route(system: bool, game_pid: Option<u32>) -> Result<()> {
    match game_pid {
        Some(0) => bail!("Select a running game window to record its audio."),
        Some(_) if !system => bail!("Turn on System audio to record just the game."),
        _ => Ok(()),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Direction {
    Input,
    Output,
}

impl Direction {
    fn label(self) -> &'static str {
        match self {
            Self::Input => "input",
            Self::Output => "output",
        }
    }
}

enum PlannedInput<T> {
    Process(u32),
    Cpal {
        loopback: bool,
        name: String,
        device: T,
    },
}

#[derive(Default)]
struct DeviceCatalog {
    inputs: Option<Vec<(String, cpal::Device)>>,
    outputs: Option<Vec<(String, cpal::Device)>>,
}

impl DeviceCatalog {
    fn take(
        &mut self,
        host: &cpal::Host,
        direction: Direction,
        requested: &str,
    ) -> Result<(String, cpal::Device)> {
        let devices = match direction {
            Direction::Input => {
                if self.inputs.is_none() {
                    self.inputs = Some(named_devices(host.input_devices()?)?);
                }
                self.inputs.as_mut().unwrap()
            }
            Direction::Output => {
                if self.outputs.is_none() {
                    self.outputs = Some(named_devices(host.output_devices()?)?);
                }
                self.outputs.as_mut().unwrap()
            }
        };
        take_exact_device(devices, requested, direction.label())
    }
}

fn default_cpal_device(
    host: &cpal::Host,
    direction: Direction,
) -> Result<(String, cpal::Device)> {
    let device = match direction {
        Direction::Input => host.default_input_device().context(
            "Choose a microphone in Windows Sound settings, or turn off Microphone.",
        )?,
        Direction::Output => host.default_output_device().context(
            "Choose speakers or headphones in Windows Sound settings, or turn off System audio.",
        )?,
    };
    let name = device
        .name()
        .ok()
        .filter(|name| !name.is_empty())
        .with_context(|| {
            format!(
                "Windows couldn't identify the default audio {} device. Choose a device explicitly.",
                direction.label()
            )
        })?;
    Ok((name, device))
}

fn claim_endpoint(
    opened: &mut BTreeSet<String>,
    name: &str,
    direction: Direction,
) -> Result<()> {
    if !opened.insert(name.to_owned()) {
        bail!(
            "Duplicate audio {} device '{}'. Choose a different device for each track.",
            direction.label(),
            name
        );
    }
    Ok(())
}

fn resolve_device<T>(
    direction: Direction,
    requested: &str,
    opened: &mut BTreeSet<String>,
    default_device: &mut impl FnMut(Direction) -> Result<(String, T)>,
    exact_device: &mut impl FnMut(Direction, &str) -> Result<(String, T)>,
) -> Result<(String, T)> {
    if requested.is_empty() {
        let (name, device) = default_device(direction)?;
        claim_endpoint(opened, &name, direction)?;
        Ok((name, device))
    } else {
        // Claim before lookup so duplicate errors do not depend on device order.
        claim_endpoint(opened, requested, direction)?;
        exact_device(direction, requested)
    }
}

fn resolve_inputs<T>(
    system: bool,
    mic: bool,
    game_pid: Option<u32>,
    mic_device: &str,
    output_device: &str,
    extra_audio: &[crate::capture::AudioDevice],
    mut default_device: impl FnMut(Direction) -> Result<(String, T)>,
    mut exact_device: impl FnMut(Direction, &str) -> Result<(String, T)>,
) -> Result<Vec<PlannedInput<T>>> {
    let mut planned = Vec::with_capacity(
        usize::from(system) + usize::from(mic) + extra_audio.len(),
    );
    let mut opened_inputs = BTreeSet::new();
    let mut opened_outputs = BTreeSet::new();

    if system {
        match game_pid {
            Some(pid) => planned.push(PlannedInput::Process(pid)),
            None => {
                let (name, device) = resolve_device(
                    Direction::Output,
                    output_device,
                    &mut opened_outputs,
                    &mut default_device,
                    &mut exact_device,
                )?;
                planned.push(PlannedInput::Cpal {
                    loopback: true,
                    name,
                    device,
                });
            }
        }
    }
    if mic {
        let (name, device) = resolve_device(
            Direction::Input,
            mic_device,
            &mut opened_inputs,
            &mut default_device,
            &mut exact_device,
        )?;
        planned.push(PlannedInput::Cpal {
            loopback: false,
            name,
            device,
        });
    }
    for extra in extra_audio {
        let direction = match extra.kind.as_str() {
            "input" => Direction::Input,
            "output" => Direction::Output,
            _ => bail!(
                "Unknown extra audio device kind '{}'. Use 'input' or 'output'.",
                extra.kind
            ),
        };
        if extra.name.is_empty() {
            bail!("Extra audio {} device name cannot be empty.", direction.label());
        }
        let opened = match direction {
            Direction::Input => &mut opened_inputs,
            Direction::Output => &mut opened_outputs,
        };
        let (name, device) = resolve_device(
            direction,
            &extra.name,
            opened,
            &mut default_device,
            &mut exact_device,
        )?;
        planned.push(PlannedInput::Cpal {
            loopback: direction == Direction::Output,
            name,
            device,
        });
    }
    Ok(planned)
}

struct AudioInputs {
    streams: Vec<Input>,
    // Fields drop in declaration order. Release every stream before leaving COM.
    _com: Option<ComApartment>,
}

impl AudioInputs {
    fn new(game_pid: Option<u32>) -> Result<Self> {
        // CPAL's first device lookup can initialize an STA. Establish the MTA
        // for process loopback first. CPAL supports an existing MTA.
        let com = game_pid.map(|_| ComApartment::new()).transpose()?;
        Ok(Self {
            streams: Vec::new(),
            _com: com,
        })
    }
}

fn open_inputs(
    system: bool,
    mic: bool,
    game_pid: Option<u32>,
    mic_device: &str,
    output_device: &str,
    extra_audio: &[crate::capture::AudioDevice],
) -> Result<AudioInputs> {
    let mut inputs = AudioInputs::new(game_pid)?;
    let host = cpal::default_host();
    let mut catalog = DeviceCatalog::default();
    // Resolve every route before starting any stream. If a later open fails,
    // the session drops all streams that were already opened.
    let planned = resolve_inputs(
        system,
        mic,
        game_pid,
        mic_device,
        output_device,
        extra_audio,
        |direction| default_cpal_device(&host, direction),
        |direction, name| catalog.take(&host, direction, name),
    )?;
    let tracks = planned.len();
    inputs.streams.reserve(tracks);
    for (index, input) in planned.into_iter().enumerate() {
        let opened = match input {
            PlannedInput::Process(pid) => Input::open_process(pid).with_context(|| {
                format!("Couldn't open game audio on track {} of {}", index + 1, tracks)
            }),
            PlannedInput::Cpal {
                loopback,
                name,
                device,
            } => Input::open(loopback, device).with_context(|| {
                format!(
                    "Couldn't open audio device '{}' on track {} of {}",
                    name,
                    index + 1,
                    tracks
                )
            }),
        };
        inputs.streams.push(opened?);
    }
    Ok(inputs)
}

// A device may take longer to open than its partner. Count startup time once
// for all inputs and fill the gap before the first common PCM sample.
fn startup_silence(out: &mut impl Write, tracks: usize, delay: Duration) -> std::io::Result<()> {
    let frames = (delay.min(Duration::from_secs(8)).as_micros() * 48000 / 1_000_000) as usize;
    let mut remaining = frames * 4 * tracks;
    let zero = [0u8; 3840];
    while remaining > 0 {
        let n = remaining.min(zero.len());
        out.write_all(&zero[..n])?;
        remaining -= n;
    }
    Ok(())
}

fn interleave(pcm: &[[[i16; 2]; 480]], raw: &mut Vec<u8>) {
    for frame in 0..480 {
        for track in pcm {
            for sample in track[frame] {
                raw.extend_from_slice(&sample.to_le_bytes());
            }
        }
    }
}

fn scale_mic_sample(sample: i16, mic_volume: u16) -> i16 {
    if mic_volume == 0 {
        return 0;
    }
    if mic_volume == 100 {
        return sample;
    }
    let scaled = i32::from(sample) * i32::from(mic_volume);
    let rounded = if scaled >= 0 {
        (scaled + 50) / 100
    } else {
        (scaled - 50) / 100
    };
    rounded.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16
}

fn apply_mic_volume(
    pcm: &mut [[[i16; 2]; 480]],
    system: bool,
    mic: bool,
    mic_volume: u16,
) {
    if !mic || mic_volume == 100 {
        return;
    }
    for frame in &mut pcm[usize::from(system)] {
        for sample in frame {
            *sample = scale_mic_sample(*sample, mic_volume);
        }
    }
}

fn peak_level(pcm: &[[i16; 2]]) -> f32 {
    let max = pcm
        .iter()
        .flatten()
        .fold(0_i32, |max, sample| max.max(i32::from(*sample).abs()));
    (max as f32 / 32768.0).clamp(0.0, 1.0)
}

fn validate_track_count(system: bool, mic: bool, extras: usize) -> Result<()> {
    let total = usize::from(system) + usize::from(mic) + extras;
    if !(1..=8).contains(&total) {
        bail!("Audio capture needs between 1 and 8 tracks. Selected {total}.");
    }
    Ok(())
}

// A bounded, clocked PCM stream keeps a silent desktop in sync with the mic.
// CPAL streams remain on the thread that opened them.
pub fn feed(
    mut pipe: ChildStdin,
    system: bool,
    mic: bool,
    stop: Cancel,
    problem: Arc<Mutex<String>>,
    game_pid: Option<u32>,
    mic_device: String,
    output_device: String,
    epoch: Instant,
    extra_audio: Vec<crate::capture::AudioDevice>,
    mic_volume: u16,
) -> Result<()> {
    ensure!(mic_volume <= 200, "Microphone volume must be between 0 and 200.");
    validate_audio_route(system, game_pid)?;
    crate::capture::validate_extra_audio(&extra_audio)?;
    validate_track_count(system, mic, extra_audio.len())?;
    let (ready, rx) = std::sync::mpsc::sync_channel(1);
    thread::spawn(move || {
        let mut session = match open_inputs(
            system,
            mic,
            game_pid,
            &mic_device,
            &output_device,
            &extra_audio,
        ) {
            Ok(inputs) => inputs,
            Err(e) => {
                let _ = ready.send(Err(format!("{e:#}")));
                return;
            }
        };
        let inputs = &mut session.streams;
        // Poll every process source before clearing any queue so all tracks
        // discard the same startup interval.
        for input in inputs.iter() {
            if let Source::Process(process) = &input.source {
                if let Err(e) = process.poll(&input.queue) {
                    let _ = ready.send(Err(format!("{e:#}")));
                    return;
                }
            }
        }
        for input in inputs.iter() {
            input.queue.lock().clear();
        }
        let synchronized = Instant::now();
        if ready.send(Ok(())).is_err() {
            return;
        }
        if startup_silence(&mut pipe, inputs.len(), synchronized.duration_since(epoch)).is_err() {
            return;
        }
        let tracks = inputs.len();
        let mut pcm = vec![[[0_i16; 2]; 480]; tracks];
        let mut raw = Vec::with_capacity(480 * 4 * tracks);
        let tick = Duration::from_millis(10);
        let mut next = synchronized + Duration::from_millis(35);
        while !stop.load(Ordering::Acquire) {
            let t = Instant::now();
            if next > t {
                thread::sleep(next - t)
            }
            next += tick;
            if next + Duration::from_millis(500) < t {
                next = t
            }
            for (i, s) in inputs.iter_mut().enumerate() {
                if s.failed.load(Ordering::Relaxed) {
                    *problem.lock() = format!(
                        "Audio device disconnected on track {} of {}. Check Windows sound settings before recording again.",
                        i + 1,
                        tracks
                    );
                    return;
                }
                if let Err(e) = s.block(&mut pcm[i]) {
                    *problem.lock() = format!(
                        "ZP control stopped recording audio on track {} of {}. {e:#}",
                        i + 1,
                        tracks
                    );
                    return;
                }
            }
            apply_mic_volume(&mut pcm, system, mic, mic_volume);
            raw.clear();
            interleave(&pcm, &mut raw);
            if pipe.write_all(&raw).is_err() {
                break;
            }
        }
    });
    let r = rx
        .recv_timeout(Duration::from_secs(8))
        .context("The audio device didn't respond. Check your Windows Sound settings and try again.")?;
    r.map_err(anyhow::Error::msg)
}

pub fn microphone_test(
    device: &str,
    cancel: &Cancel,
    mut level: impl FnMut(f32),
) -> Result<Vec<u8>> {
    cancelled(cancel)?;
    let mut session = open_inputs(false, true, None, device, "", &[])?;
    let input = session
        .streams
        .first_mut()
        .context("The microphone didn't open.")?;
    input.queue.lock().clear();
    let mut pcm = [[0_i16; 2]; 480];
    let mut raw = Vec::with_capacity(500 * 480 * 4);
    let tick = Duration::from_millis(10);
    let mut next = Instant::now() + Duration::from_millis(35);
    let mut peak = 0.0_f32;
    for block in 0..500 {
        cancelled(cancel)?;
        let t = Instant::now();
        if next > t {
            thread::sleep(next - t);
        }
        next += tick;
        if next + Duration::from_millis(500) < t {
            next = t;
        }
        cancelled(cancel)?;
        ensure!(
            !input.failed.load(Ordering::Relaxed),
            "Audio device disconnected during microphone test. Check Windows sound settings and try again."
        );
        input.block(&mut pcm)?;
        interleave(std::slice::from_ref(&pcm), &mut raw);
        peak = peak.max(peak_level(&pcm));
        if (block + 1) % 10 == 0 {
            level(peak);
            peak = 0.0;
        }
    }
    cancelled(cancel)?;
    ensure!(
        !input.failed.load(Ordering::Relaxed),
        "Audio device disconnected during microphone test. Check Windows sound settings and try again."
    );
    Ok(raw)
}

#[cfg(test)]
mod tests {
    use super::{
        apply_mic_volume, claim_endpoint, exact_device, interleave, microphone_test, peak_level,
        resolve_inputs, scale_mic_sample, selectable_names, validate_audio_route,
        validate_track_count, AudioInputs, Direction, PlannedInput,
    };
    use anyhow::Result;
    use win_api::Win32::{
        Foundation::{RPC_E_CHANGED_MODE, S_FALSE, S_OK},
        System::Com::{
            CoInitializeEx, CoUninitialize, COINIT, COINIT_APARTMENTTHREADED, COINIT_MULTITHREADED,
        },
    };

    // Probe the actual Windows apartment without leaving an extra COM reference.
    fn try_mode(mode: COINIT) -> windows_core::HRESULT {
        let hr = unsafe { CoInitializeEx(None, mode) };
        if hr.is_ok() {
            unsafe { CoUninitialize() };
        }
        hr
    }

    #[test]
    fn game_audio_owns_the_mta_before_the_first_device_lookup() -> Result<()> {
        std::thread::spawn(|| {
            let session = AudioInputs::new(Some(42))?;
            // CPAL requests an STA on its first enumeration and accepts an
            // existing MTA. No actual microphone or speaker needs to be opened.
            assert_eq!(try_mode(COINIT_APARTMENTTHREADED), RPC_E_CHANGED_MODE);
            assert_eq!(try_mode(COINIT_MULTITHREADED), S_FALSE);
            drop(session);
            assert_eq!(try_mode(COINIT_APARTMENTTHREADED), S_OK);
            Ok(())
        })
        .join()
        .unwrap()
    }

    #[test]
    fn device_only_capture_leaves_the_thread_mode_to_cpal() -> Result<()> {
        std::thread::spawn(|| {
            let _session = AudioInputs::new(None)?;
            assert_eq!(try_mode(COINIT_APARTMENTTHREADED), S_OK);
            Ok(())
        })
        .join()
        .unwrap()
    }

    #[test]
    fn failed_game_route_releases_only_its_own_com_reference() -> Result<()> {
        std::thread::spawn(|| {
            let outer = super::ComApartment::new()?;
            // Fail during planning, before any stream can start.
            let invalid = [extra("unknown", "Invalid device")];
            let error = super::open_inputs(true, false, Some(42), "", "", &invalid)
                .err()
                .expect("invalid device was accepted");
            assert!(error.to_string().contains("Unknown extra audio device"));
            assert_eq!(try_mode(COINIT_MULTITHREADED), S_FALSE);
            drop(outer);
            assert_eq!(try_mode(COINIT_APARTMENTTHREADED), S_OK);
            Ok(())
        })
        .join()
        .unwrap()
    }

    fn pcm_tracks() -> Vec<[[i16; 2]; 480]> {
        vec![
            [[1000, -1000]; 480],
            [[2000, -2000]; 480],
            [[3000, -3000]; 480],
        ]
    }

    fn extra(kind: &str, name: &str) -> crate::capture::AudioDevice {
        crate::capture::AudioDevice {
            kind: kind.to_string(),
            name: name.to_string(),
        }
    }

    #[test]
    fn mic_gain_scales_rounds_symmetrically_and_saturates() {
        for sample in [i16::MIN, -12345, 0, 12345, i16::MAX] {
            assert_eq!(scale_mic_sample(sample, 0), 0);
            assert_eq!(scale_mic_sample(sample, 100), sample);
        }
        assert_eq!(scale_mic_sample(1000, 50), 500);
        assert_eq!(scale_mic_sample(-1000, 50), -500);
        assert_eq!(scale_mic_sample(1000, 150), 1500);
        assert_eq!(scale_mic_sample(-1000, 150), -1500);
        assert_eq!(scale_mic_sample(1000, 200), 2000);
        assert_eq!(scale_mic_sample(-1000, 200), -2000);
        assert_eq!(scale_mic_sample(3, 50), 2);
        assert_eq!(scale_mic_sample(-3, 50), -2);
        assert_eq!(scale_mic_sample(1, 50), 1);
        assert_eq!(scale_mic_sample(-1, 50), -1);
        assert_eq!(scale_mic_sample(1, 49), 0);
        assert_eq!(scale_mic_sample(-1, 49), 0);
        assert_eq!(scale_mic_sample(30000, 200), i16::MAX);
        assert_eq!(scale_mic_sample(-30000, 200), i16::MIN);
        assert_eq!(scale_mic_sample(i16::MAX, 200), i16::MAX);
        assert_eq!(scale_mic_sample(i16::MIN, 200), i16::MIN);
    }

    #[test]
    fn mic_gain_routes_only_to_the_primary_microphone() {
        let mut mic_only = vec![[[1000_i16, -1000]; 480]];
        apply_mic_volume(&mut mic_only, false, true, 50);
        assert!(mic_only[0].iter().all(|frame| *frame == [500, -500]));

        let mut routed = pcm_tracks();
        let before = routed.clone();
        apply_mic_volume(&mut routed, true, true, 50);
        assert_eq!(routed[0], before[0]);
        assert!(routed[1].iter().all(|frame| *frame == [1000, -1000]));
        assert_eq!(routed[2], before[2]);
    }

    #[test]
    fn mic_gain_does_nothing_when_the_microphone_is_off() {
        let mut pcm = pcm_tracks();
        let before = pcm.clone();
        apply_mic_volume(&mut pcm, true, false, 0);
        apply_mic_volume(&mut pcm, false, false, 200);
        assert_eq!(pcm, before);
    }

    #[test]
    fn peak_level_uses_both_stereo_channels_and_normalizes_i16_min() {
        assert_eq!(peak_level(&[[0, 0]]), 0.0);
        assert_eq!(peak_level(&[[i16::MIN, 0]]), 1.0);
        assert_eq!(peak_level(&[[0, i16::MIN]]), 1.0);
        assert_eq!(peak_level(&[[16384, 0], [0, -16384]]), 0.5);
        assert!(peak_level(&[[i16::MAX, i16::MIN]]).is_finite());
    }

    #[test]
    fn microphone_test_precancelled_returns_before_opening_a_device() {
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        let mut called = false;
        let result = microphone_test("__zp_test_no_such_microphone__", &cancel, |_| called = true);
        assert_eq!(result.err().unwrap().to_string(), "Canceled");
        assert!(!called);
    }

    #[test]
    fn padding_matches_the_number_of_pcm_channels_and_stays_bounded() {
        for (tracks, millis, bytes) in [
            (1, 0, 0),
            (1, 35, 6720),
            (2, 137, 52608),
            (2, 30000, 3072000),
            (3, 35, 20160),
            (8, 1, 1536),
            (8, 30000, 12288000),
        ] {
            let mut out = Vec::new();
            super::startup_silence(&mut out, tracks, std::time::Duration::from_millis(millis))
                .unwrap();
            assert_eq!(out.len(), bytes);
            assert!(out.iter().all(|sample| *sample == 0));
        }
    }

    #[test]
    fn zero_pid_cannot_select_system_loopback() {
        assert!(validate_audio_route(true, Some(0)).is_err());
        assert!(validate_audio_route(false, Some(0)).is_err());
    }

    #[test]
    fn game_pid_requires_system_audio() {
        assert!(validate_audio_route(false, Some(42)).is_err());
        assert!(validate_audio_route(true, Some(42)).is_ok());
    }

    #[test]
    fn no_game_pid_allows_system_or_mic_only() {
        assert!(validate_audio_route(true, None).is_ok());
        assert!(validate_audio_route(false, None).is_ok());
    }

    #[test]
    fn device_list_omits_empty_and_ambiguous_names() {
        let devices = vec![
            ("Mic".to_string(), 1),
            ("Mic".to_string(), 2),
            ("Line".to_string(), 3),
            (String::new(), 4),
        ];
        assert_eq!(selectable_names(&devices), vec!["Line".to_string()]);
    }

    #[test]
    fn exact_device_requires_one_case_sensitive_match() {
        let devices = vec![("Mic".to_string(), 1), ("Other".to_string(), 2)];
        assert_eq!(exact_device(devices, "Mic", "input").unwrap(), 1);
        assert!(exact_device(vec![("Mic".to_string(), 1)], "mic", "input").is_err());
    }

    #[test]
    fn exact_device_rejects_missing_and_ambiguous_names() {
        assert!(exact_device(vec![("Mic".to_string(), 1)], "Missing", "input").is_err());
        assert!(exact_device(
            vec![("Mic".to_string(), 1), ("Mic".to_string(), 2)],
            "Mic",
            "input"
        )
        .is_err());
    }

    #[test]
    fn duplicate_claims_are_scoped_to_direction() {
        let mut outputs = std::collections::BTreeSet::new();
        claim_endpoint(&mut outputs, "Speakers", Direction::Output).unwrap();
        assert!(claim_endpoint(&mut outputs, "Speakers", Direction::Output).is_err());
        let mut inputs = std::collections::BTreeSet::new();
        claim_endpoint(&mut inputs, "Speakers", Direction::Input).unwrap();
    }

    #[test]
    fn track_count_allows_extras_only_and_rejects_empty_or_nine_tracks() {
        assert!(validate_track_count(false, false, 1).is_ok());
        assert!(validate_track_count(false, false, 8).is_ok());
        assert!(validate_track_count(true, true, 6).is_ok());
        assert!(validate_track_count(false, false, 0).is_err());
        assert!(validate_track_count(false, false, 9).is_err());
        assert!(validate_track_count(true, true, 7).is_err());
    }

    #[test]
    fn default_primary_rejects_extra_with_effective_default_name() {
        for (system, mic, kind, direction) in [
            (true, false, "output", Direction::Output),
            (false, true, "input", Direction::Input),
        ] {
            let extras = vec![extra(kind, "Default")];
            let result = resolve_inputs(
                system,
                mic,
                None,
                "",
                "",
                &extras,
                |actual| {
                    assert_eq!(actual, direction);
                    Ok(("Default".to_string(), 1))
                },
                |_, _| -> Result<(String, usize)> {
                    panic!("duplicate must be rejected before device lookup")
                },
            );
            assert!(result
                .err()
                .unwrap()
                .to_string()
                .contains("Duplicate audio"));
        }
    }

    #[test]
    fn explicit_primary_and_duplicate_extras_are_rejected() {
        let extras = vec![extra("output", "Speakers")];
        let result = resolve_inputs(
            true,
            false,
            None,
            "",
            "Speakers",
            &extras,
            |_| -> Result<(String, usize)> { panic!("named primary used default") },
            |_, name| Ok((name.to_string(), 1)),
        );
        assert!(result.err().unwrap().to_string().contains("Duplicate audio"));

        let extras = vec![extra("input", "Mic"), extra("input", "Mic")];
        let result = resolve_inputs(
            false,
            false,
            None,
            "",
            "",
            &extras,
            |_| -> Result<(String, usize)> { panic!("extra used default") },
            |_, name| Ok((name.to_string(), 1)),
        );
        assert!(result.err().unwrap().to_string().contains("Duplicate audio"));
    }

    #[test]
    fn missing_and_ambiguous_explicit_devices_never_use_default() {
        for error in ["missing", "ambiguous"] {
            let extras = vec![extra("input", "Mic")];
            let result = resolve_inputs(
                false,
                false,
                None,
                "",
                "",
                &extras,
                |_| -> Result<(String, usize)> { panic!("missing device used default") },
                |_, _| -> Result<(String, usize)> {
                    anyhow::bail!("selected device is {error}")
                },
            );
            assert_eq!(
                result.err().unwrap().to_string(),
                format!("selected device is {error}")
            );
        }
    }

    #[test]
    fn disabled_primary_does_not_claim_or_open_its_device() {
        let extras = vec![extra("input", "Mic"), extra("output", "Speakers")];
        let planned = resolve_inputs(
            false,
            false,
            None,
            "Mic",
            "Speakers",
            &extras,
            |_| -> Result<(String, usize)> { panic!("disabled primary used default") },
            |direction, name| {
                Ok((
                    name.to_string(),
                    if direction == Direction::Input { 1 } else { 2 },
                ))
            },
        )
        .unwrap();
        assert_eq!(planned.len(), 2);
        match &planned[0] {
            PlannedInput::Cpal {
                loopback,
                name,
                device,
            } => {
                assert!(!loopback);
                assert_eq!(name, "Mic");
                assert_eq!(*device, 1);
            }
            _ => panic!("missing extra input"),
        }
        match &planned[1] {
            PlannedInput::Cpal {
                loopback,
                name,
                device,
            } => {
                assert!(loopback);
                assert_eq!(name, "Speakers");
                assert_eq!(*device, 2);
            }
            _ => panic!("missing extra output"),
        }
    }

    #[test]
    fn process_loopback_does_not_claim_an_output_endpoint() {
        let extras = vec![extra("output", "Speakers")];
        let planned = resolve_inputs(
            true,
            false,
            Some(42),
            "",
            "",
            &extras,
            |_| -> Result<(String, usize)> { panic!("process capture used default output") },
            |direction, name| {
                assert_eq!(direction, Direction::Output);
                Ok((name.to_string(), 9))
            },
        )
        .unwrap();
        assert!(matches!(
            planned.first(),
            Some(PlannedInput::Process(42))
        ));
        assert!(matches!(
            &planned[1],
            PlannedInput::Cpal {
                loopback: true,
                device: 9,
                ..
            }
        ));
    }

    #[test]
    fn interleaving_preserves_track_then_stereo_order() {
        let mut pcm = vec![[[0_i16; 2]; 480]; 3];
        pcm[0][0] = [1, 2];
        pcm[1][0] = [3, 4];
        pcm[2][0] = [-5, 6];
        pcm[0][1] = [7, 8];
        pcm[1][1] = [9, 10];
        pcm[2][1] = [11, 12];
        let mut raw = Vec::new();
        interleave(&pcm, &mut raw);
        let samples: Vec<i16> = raw
            .chunks_exact(2)
            .map(|bytes| i16::from_le_bytes([bytes[0], bytes[1]]))
            .collect();
        assert_eq!(
            &samples[..12],
            &[1, 2, 3, 4, -5, 6, 7, 8, 9, 10, 11, 12]
        );
        assert_eq!(raw.len(), 480 * 4 * 3);
    }
}
