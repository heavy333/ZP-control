use crate::{
    core::{now, safe_name, uid, Core},
    media::{command, copy_unique, run, run_with_input, Cancel, Temp, Tools},
    replay::{self, Buffer, Snapshot},
};
use anyhow::{bail, ensure, Context, Result};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{atomic::Ordering, Arc},
    thread,
    time::{Duration, Instant},
};
fn default_seconds() -> u32 {
    30
}

fn deserialize_seconds<'de, D>(deserializer: D) -> std::result::Result<u32, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(Option::<u32>::deserialize(deserializer)?.unwrap_or_else(default_seconds))
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct AudioDevice {
    pub kind: String,
    pub name: String,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default, rename_all = "camelCase")]
pub struct Config {
    pub source: String,
    pub source_name: String,
    pub game: String,
    pub fps: u32,
    pub height: u32,
    pub mbps: u32,
    #[serde(default = "default_seconds", deserialize_with = "deserialize_seconds")]
    pub seconds: u32,
    #[serde(skip)]
    pub buffer_seconds: u32,
    pub system: bool,
    #[serde(default)]
    pub game_only: bool,
    pub mic: bool,
    #[serde(default)]
    pub mic_device: String,
    #[serde(default = "default_mic_volume")]
    pub mic_volume: u16,
    #[serde(default)]
    pub output_device: String,
    #[serde(default)]
    pub extra_audio: Vec<AudioDevice>,
    pub cursor: bool,
    pub encoder: String,
    pub replay: bool,
}
fn default_mic_volume() -> u16 {
    100
}
impl Default for Config {
    fn default() -> Self {
        Self {
            source: String::new(),
            source_name: String::new(),
            game: String::new(),
            fps: 60,
            height: 1080,
            mbps: 14,
            seconds: 30,
            buffer_seconds: 0,
            system: true,
            game_only: false,
            mic: false,
            mic_device: String::new(),
            mic_volume: 100,
            output_device: String::new(),
            extra_audio: Vec::new(),
            cursor: true,
            encoder: "auto".into(),
            replay: false,
        }
    }
}
const MAX_BUFFER_SECONDS: u32 = 300;
const MAX_BOOKMARKS: usize = 200;
const BOOKMARK_DEBOUNCE: f64 = 0.5;

fn buffer_budget(seconds: u32, settings: &Value) -> u32 {
    [
        ("replay15Key", 15),
        ("replay30Key", 30),
        ("replay60Key", 60),
    ]
    .into_iter()
    .filter(|(key, _)| {
        settings
            .get(*key)
            .and_then(Value::as_str)
            .is_some_and(|value| !value.trim().is_empty())
    })
    .fold(seconds, |budget, (_, seconds)| budget.max(seconds))
    .min(MAX_BUFFER_SECONDS)
}

fn select_replay_rows(
    rows: &[Segment],
    event: f64,
    seconds: u32,
    strict: bool,
) -> Result<Vec<Segment>> {
    ensure!(!rows.is_empty(), "No video is available for this replay yet.");
    ensure!(event.is_finite() && seconds > 0, "Invalid replay length.");
    let cut = event - seconds as f64;
    let selected = rows
        .iter()
        .filter(|row| row.end > cut && row.start < event + 0.001)
        .cloned()
        .collect::<Vec<_>>();
    let Some(first) = selected.first() else {
        bail!("No video is available for this replay yet.")
    };
    let last = selected.last().unwrap();
    ensure!(
        first.start <= cut + 0.001 || (!strict && cut <= 0.),
        "There isn't enough video for a replay of that length."
    );
    ensure!(
        last.end + 0.001 >= event,
        "There isn't enough video for a replay of that length."
    );
    ensure!(
        selected
            .windows(2)
            .all(|pair| (pair[1].start - pair[0].end).abs() <= 0.25),
        "Part of the replay is missing."
    );
    Ok(selected)
}

#[cfg(test)]
fn validate_replay_coverage(
    rows: &[Segment],
    event: f64,
    seconds: u32,
    strict: bool,
) -> Result<()> {
    select_replay_rows(rows, event, seconds, strict).map(|_| ())
}

fn validate_replay_length(seconds: u32) -> Result<()> {
    ensure!(
        matches!(seconds, 15 | 30 | 60),
        "Replay length must be 15, 30, or 60 seconds."
    );
    Ok(())
}

fn replay_request_seconds(value: &Value, cfg: &Config) -> Result<Option<u32>> {
    ensure!(
        cfg.replay,
        "Full recording is active. Add a bookmark to clip this moment later."
    );
    let requested = match value {
        Value::Null => None,
        Value::Object(map) if map.is_empty() => None,
        Value::Object(map) => map.get("seconds"),
        _ => bail!("Invalid replay length."),
    };
    match requested {
        None | Some(Value::Null) => Ok(None),
        Some(value) => {
            let seconds = value
                .as_u64()
                .context("Replay length must be a whole number of seconds.")?;
            let seconds = u32::try_from(seconds).context("Replay length is too large.")?;
            validate_replay_length(seconds)?;
            ensure!(seconds <= cfg.buffer_seconds, "Choose a shorter replay.");
            Ok(Some(seconds))
        }
    }
}

fn validate_bookmark_config(cfg: &Config) -> Result<()> {
    ensure!(
        !cfg.replay,
        "Bookmarks are available only for full recordings."
    );
    Ok(())
}

fn sanitize_bookmarks(values: impl IntoIterator<Item = f64>, duration: f64) -> Vec<f64> {
    let mut clean = values
        .into_iter()
        .filter(|value| value.is_finite() && *value >= 0. && *value <= duration)
        .collect::<Vec<_>>();
    clean.sort_by(f64::total_cmp);
    clean.dedup_by(|a, b| (*a - *b).abs() < BOOKMARK_DEBOUNCE);
    clean.truncate(MAX_BOOKMARKS);
    clean
}

fn add_bookmark(bookmarks: &mut Vec<f64>, at: f64) -> Result<bool> {
    ensure!(at.is_finite() && at >= 0., "Invalid bookmark time.");
    if let Some(previous) = bookmarks.last() {
        ensure!(at > *previous, "Bookmark times must increase.");
        if at - *previous < BOOKMARK_DEBOUNCE {
            return Ok(false);
        }
    }
    if bookmarks.len() >= MAX_BOOKMARKS {
        return Ok(false);
    }
    bookmarks.push(at);
    Ok(true)
}

fn write_bookmarks(dir: &Path, bookmarks: &[f64]) -> Result<()> {
    let data = serde_json::to_vec(bookmarks)?;
    let path = dir.join("bookmarks.json");
    let temporary = Temp(dir.join(format!(".bookmarks-{}.tmp", uid())));
    let mut file = fs::File::create(&temporary.0)?;
    file.write_all(&data)?;
    file.sync_all()?;
    drop(file);
    #[cfg(not(windows))]
    fs::rename(&temporary.0, &path)?;
    #[cfg(windows)]
    {
        // Windows rename does not replace an existing file. Keep the previous
        // generation available if interruption happens between the two renames.
        let backup = dir.join("bookmarks.backup.json");
        if path.exists() {
            if backup.exists() {
                fs::remove_file(&backup)?;
            }
            fs::rename(&path, &backup)?;
        }
        if let Err(error) = fs::rename(&temporary.0, &path) {
            if backup.exists() {
                let _ = fs::rename(&backup, &path);
            }
            return Err(error.into());
        }
        let _ = fs::remove_file(backup);
    }
    Ok(())
}

fn read_config(dir: &Path) -> Option<Config> {
    fs::read(dir.join("config.json"))
        .ok()
        .and_then(|data| serde_json::from_slice(&data).ok())
}

fn write_output_name(dir: &Path, out: &Path) -> Result<()> {
    let name = out
        .file_name()
        .and_then(|name| name.to_str())
        .context("Capture output has no valid filename.")?;
    ensure!(
        Path::new(name).file_name().and_then(|part| part.to_str()) == Some(name),
        "Invalid capture output filename."
    );
    fs::write(dir.join("output"), name)?;
    Ok(())
}

fn read_output_name(dir: &Path) -> Option<String> {
    let name = fs::read_to_string(dir.join("output")).ok()?;
    let name = name.trim();
    (Path::new(name).file_name().and_then(|part| part.to_str()) == Some(name))
        .then(|| name.to_owned())
}

fn read_bookmark_file(path: &Path) -> Option<Vec<f64>> {
    let value = fs::read(path)
        .ok()
        .and_then(|data| serde_json::from_slice::<Value>(&data).ok())?;
    let values = value.as_array()?;
    Some(sanitize_bookmarks(
        values.iter().filter_map(Value::as_f64),
        f64::INFINITY,
    ))
}

fn read_bookmarks(dir: &Path) -> Vec<f64> {
    read_bookmark_file(&dir.join("bookmarks.json"))
        .or_else(|| read_bookmark_file(&dir.join("bookmarks.backup.json")))
        .unwrap_or_default()
}

fn game_window(cfg: &Config) -> Result<usize> {
    let (kind, id) = cfg
        .source
        .split_once(':')
        .context("Choose a game window for game-only audio.")?;
    ensure!(kind == "hwnd", "Game-only audio requires a window source.");
    let handle = id.parse::<usize>().context("Choose a valid game window.")?;
    ensure!(handle != 0, "Choose a valid game window.");
    Ok(handle)
}

fn validate_game_only(cfg: &Config) -> Result<()> {
    if cfg.game_only {
        ensure!(cfg.system, "Game-only audio requires system audio.");
        game_window(cfg)?;
    }
    Ok(())
}

#[cfg(windows)]
fn resolve_game_pid(cfg: &Config) -> Result<Option<u32>> {
    validate_game_only(cfg)?;
    if !cfg.game_only {
        return Ok(None);
    }
    let hwnd = game_window(cfg)? as windows_sys::Win32::Foundation::HWND;
    let mut pid = 0;
    let thread = unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId(hwnd, &mut pid)
    };
    ensure!(
        thread != 0 && pid != 0,
        "The selected game window is no longer available."
    );
    Ok(Some(pid))
}

pub(crate) fn validate_extra_audio(extras: &[AudioDevice]) -> Result<()> {
    ensure!(extras.len() <= 6, "Choose at most 6 additional audio devices.");
    for (index, device) in extras.iter().enumerate() {
        ensure!(
            matches!(device.kind.as_str(), "input" | "output"),
            "Invalid additional audio device type."
        );
        ensure!(
            !device.name.trim().is_empty()
                && !device.name.chars().any(char::is_control)
                && device.name.len() <= 512
                && device.name.chars().count() <= 512,
            "Invalid additional audio device name."
        );
        ensure!(
            !extras[..index].iter().any(|previous| {
                previous.kind == device.kind && previous.name == device.name
            }),
            "Additional audio devices must be distinct."
        );
    }
    Ok(())
}

fn validate_audio_config(cfg: &Config) -> Result<()> {
    validate_extra_audio(&cfg.extra_audio)?;
    ensure!(cfg.mic_volume <= 200, "Choose a microphone volume between 0% and 200%.");
    ensure!(audio_labels(cfg).len() <= 8, "Choose at most 8 audio tracks.");
    for name in [&cfg.mic_device, &cfg.output_device] {
        if !name.is_empty() {
            ensure!(!name.chars().any(char::is_control), "Invalid audio device name.");
        }
    }
    if cfg.system && !cfg.game_only && !cfg.output_device.is_empty() {
        ensure!(
            !cfg.extra_audio.iter().any(|device| {
                device.kind == "output" && device.name == cfg.output_device
            }),
            "The selected output device is already included."
        );
    }
    if cfg.mic && !cfg.mic_device.is_empty() {
        ensure!(
            !cfg.extra_audio.iter().any(|device| {
                device.kind == "input" && device.name == cfg.mic_device
            }),
            "The selected microphone is already included."
        );
    }
    Ok(())
}

fn has_audio(cfg: &Config) -> bool {
    cfg.system || cfg.mic || !cfg.extra_audio.is_empty()
}

fn audio_labels(cfg: &Config) -> Vec<String> {
    let mut labels = Vec::new();
    if cfg.system {
        labels.push(if cfg.game_only {
            "Game audio".into()
        } else if !cfg.output_device.is_empty() {
            cfg.output_device.clone()
        } else {
            "System audio".into()
        });
    }
    if cfg.mic {
        labels.push(if cfg.mic_device.is_empty() {
            "Microphone".into()
        } else {
            cfg.mic_device.clone()
        });
    }
    labels.extend(cfg.extra_audio.iter().map(|device| device.name.clone()));
    labels
}

fn audio_metadata(cmd: &mut Command, index: usize, label: &str) {
    let tag = format!("-metadata:s:a:{index}");
    cmd.arg(&tag)
        .arg(format!("title={label}"))
        .arg(&tag)
        .arg(format!("handler_name={label}"));
}

#[derive(Clone, Debug)]
struct Segment {
    name: String,
    start: f64,
    end: f64,
}
fn retained_parts(dir: &Path) -> Vec<Segment> {
    parts(dir)
        .into_iter()
        .filter(|row| dir.join(&row.name).is_file())
        .collect()
}

fn parts(dir: &Path) -> Vec<Segment> {
    let s = fs::read_to_string(dir.join("parts.csv")).unwrap_or_default();
    s.lines()
        .filter_map(|line| {
            let mut fields = line.split(',');
            let name = fields.next()?.trim_matches('"');
            let suffix = name.strip_prefix("part")?.strip_suffix(".mkv")?;
            if suffix.len() != 8 || !suffix.chars().all(|c| c.is_ascii_digit()) {
                return None;
            }
            let start = fields.next()?.parse::<f64>().ok()?;
            let end = fields.next()?.parse::<f64>().ok()?;
            (start >= 0.0 && end.is_finite() && end > start).then(|| Segment {
                name: name.into(),
                start,
                end,
            })
        })
        .collect()
}
// Hardware encoders need their native frame type. Forcing yuv420p on a
// D3D11 input would move uncompressed frames back through system memory.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum VideoPath {
    Cpu,
    Nvenc,
    Amf,
    QuickSync,
}

impl VideoPath {
    fn preferred(encoder: &str) -> Self {
        match encoder {
            "h264_nvenc" => Self::Nvenc,
            "h264_amf" => Self::Amf,
            "h264_qsv" => Self::QuickSync,
            _ => Self::Cpu,
        }
    }

    fn format(self) -> &'static str {
        match self {
            Self::Cpu => "yuv420p",
            Self::Nvenc | Self::Amf => "d3d11",
            Self::QuickSync => "qsv",
        }
    }

    fn filters(self, fps: u32, capture_epoch: Option<u64>) -> String {
        // Windows Graphics Capture starts its clock at the first texture. The
        // raw audio input can already contain hundreds of milliseconds by then.
        // Align once at startup and preserve the original frame intervals.
        // Silent replay also needs the same clock as the hotkey.
        let rate = if let Some(ms) = capture_epoch {
            format!("setpts='PTS+clip(RTCSTART/1000000-{ms}/1000,0,8)/TB',fps={fps}:start_time=0")
        } else {
            format!("fps={fps}")
        };
        match self {
            Self::Cpu => format!("hwdownload,format=bgra,{rate},format=yuv420p"),
            // gfxcapture scales to the requested dimensions on the GPU. Feed its
            // BGRA textures directly to the encoder. Avoid carrying an RGB/full
            // range tag into the limited-range YUV stream produced by NVENC.
            Self::Nvenc | Self::Amf => format!("{rate},setparams=range=limited:colorspace=bt470bg"),
            // Direct mapping fails explicitly on unsupported adapters. The QSV
            // video processor converts the mapped RGB texture to NV12.
            Self::QuickSync => format!("{rate},hwmap=derive_device=qsv:mode=read+direct,format=qsv,vpp_qsv=format=nv12,setparams=range=limited:colorspace=bt470bg"),
        }
    }
}

#[derive(Debug)]
struct EncoderStartup(String);
impl std::fmt::Display for EncoderStartup {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.write_str(&self.0)
    }
}
impl std::error::Error for EncoderStartup {}

// Retry the original conversion path only when the encoder failed before
// producing a recording. Never retry a failed permission or source check.
fn start_video<T>(path: VideoPath, mut launch: impl FnMut(VideoPath) -> Result<T>) -> Result<T> {
    match launch(path) {
        Err(err) if path != VideoPath::Cpu && err.is::<EncoderStartup>() => launch(VideoPath::Cpu),
        result => result,
    }
}

fn start_buffer<T>(
    budget: Option<usize>,
    mut launch: impl FnMut(Option<usize>) -> Result<T>,
) -> Result<T> {
    match launch(budget) {
        Err(err) if budget.is_some() && err.is::<EncoderStartup>() => launch(None),
        result => result,
    }
}

fn graph(c: &Config, path: VideoPath) -> Result<String> {
    let (kind, id) = c
        .source
        .split_once(':')
        .context("Choose a screen or window.")?;
    let handle = id.parse::<usize>()?;
    ensure!(handle != 0, "Choose a valid source.");
    ensure!(
        matches!(kind, "hwnd" | "hmonitor"),
        "Select a game window or monitor."
    );
    // The 4:2:0 encoders require even dimensions. 480p would truncate to 853.
    let w = (c.height * 16 / 9).next_multiple_of(2);
    Ok(format!("gfxcapture={kind}={handle}:capture_cursor={}:display_border=1:width={w}:height={}:resize_mode=scale_aspect:max_framerate={},{}[v]",
        u8::from(c.cursor),c.height,c.fps,path.filters(c.fps,(has_audio(c) || c.replay).then(now))))
}
#[cfg(test)]
fn encode_command(tools: &Tools, dir: &Path, cfg: &Config, filter: &str, encoder: &str) -> Command {
    capture_command(tools, dir, cfg, filter, encoder, VideoPath::Cpu, false)
}

fn capture_command(
    tools: &Tools,
    dir: &Path,
    cfg: &Config,
    filter: &str,
    encoder: &str,
    path: VideoPath,
    memory: bool,
) -> Command {
    let mut c = command(&tools.ff);
    c.current_dir(dir)
        .args(["-hide_banner", "-loglevel", "error", "-nostats", "-y"]);
    let labels = audio_labels(cfg);
    let tracks = labels.len();
    if tracks > 0 {
        let channels = (tracks * 2).to_string();
        c.args([
            "-probesize",
            "32",
            "-analyzeduration",
            "0",
            "-f",
            "s16le",
            "-ar",
            "48000",
            "-ac",
            &channels,
            "-i",
            "pipe:0",
        ]);
    }
    // Raw audio arrives in bursts. Give the capture source its own graph so
    // audio reads cannot stall the frame scheduler.
    c.args(["-filter_complex", filter]);
    if tracks > 1 {
        let mut audio = format!("[0:a]asplit={tracks}");
        for index in 0..tracks {
            audio.push_str(&format!("[s{index}]"));
        }
        for index in 0..tracks {
            audio.push_str(&format!(
                ";[s{index}]pan=stereo|c0=c{}|c1=c{}[a{index}]",
                index * 2,
                index * 2 + 1
            ));
        }
        c.args(["-filter_complex", &audio]);
    }
    c.args(["-map", "[v]"]);
    // Matroska displays title, but MP4 needs handler_name after remuxing.
    for (index, label) in labels.iter().enumerate() {
        let input = if tracks == 1 {
            "0:a:0".to_owned()
        } else {
            format!("[a{index}]")
        };
        c.args(["-map", &input]);
        audio_metadata(&mut c, index, label);
    }
    if tracks > 0 {
        c.args(["-c:a", "aac", "-b:a", "160k", "-shortest"]);
    }
    c.args([
        "-c:v",
        encoder,
        "-b:v",
        &format!("{}M", cfg.mbps),
        "-g",
        &(cfg.fps * 2).to_string(),
        "-force_key_frames",
        "expr:gte(t,n_forced*2)",
        "-bf",
        "0",
        "-pix_fmt",
        path.format(),
    ]);
    if encoder == "libx264" {
        c.args([
            "-preset",
            "ultrafast",
            "-tune",
            "zerolatency",
            "-threads",
            "4",
        ]);
    }
    c.stdin(Stdio::piped()).stderr(Stdio::piped());
    if memory {
        // One video packet per finite cluster. Small or static scenes must
        // still give us a clean cut at each keyframe. Never buffer raw frames.
        c.args([
            "-f",
            "matroska",
            "-live",
            "1",
            "-write_crc32",
            "0",
            "-cluster_time_limit",
            "60",
            "-cluster_size_limit",
            "0",
            "-max_interleave_delta",
            "90000",
            "-flush_packets",
            "1",
            "pipe:1",
        ])
        .stdout(Stdio::piped());
        return c;
    }
    if cfg.replay {
        // Keep the CSV append-only while encoding. A finite FFmpeg list can
        // forget rows before prune_rows gets a chance to delete their files.
        c.args(["-segment_list_size", "0"]);
    }
    c.args([
        "-f",
        "segment",
        "-segment_format",
        "matroska",
        "-segment_time",
        "2",
        "-reset_timestamps",
        "1",
        "-segment_list",
        "parts.csv",
        "-segment_list_type",
        "csv",
        "part%08d.mkv",
    ]);
    c.stdout(Stdio::null());
    c
}
#[cfg(test)]
fn assemble(
    tools: &Tools,
    dir: &Path,
    rows: &[Segment],
    out: &Path,
    limit: Option<f64>,
) -> Result<()> {
    let config = read_config(dir);
    assemble_with_config(tools, dir, rows, out, 0.0, limit, config.as_ref()).map(|_| ())
}

fn assemble_with_config(
    tools: &Tools,
    dir: &Path,
    rows: &[Segment],
    out: &Path,
    offset: f64,
    limit: Option<f64>,
    config: Option<&Config>,
) -> Result<f64> {
    ensure!(
        !rows.is_empty(),
        "No complete frames yet. Record for at least two seconds."
    );
    let labels = match config {
        Some(cfg) => audio_labels(cfg),
        None => tools
            .probe(&dir.join(&rows[0].name), &Cancel::default())
            .ok()
            .map(|info| {
                info.audio
                    .into_iter()
                    .map(|track| track.label)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default(),
    };
    let manifest_name = format!("snapshot-{}.txt", uid());
    let manifest = Temp(dir.join(&manifest_name));
    // The segment muxer resets timestamps. Keep that zero origin and use its
    // CSV boundaries: Matroska durations include AAC padding at each join.
    let list = rows
        .iter()
        .map(|p| {
            format!(
                "file '{}'\ninpoint 0\nduration {:.6}\n",
                p.name,
                p.end - p.start
            )
        })
        .collect::<String>();
    fs::write(&manifest.0, list)?;
    let tmp = Temp(out.with_file_name(format!(".zipline-{}.mp4", uid())));
    let mut cmd = tools.ffmpeg();
    // Concat resolves segment names as URLs. A '#' in the parent directory
    // would truncate an absolute manifest path when looking up the segments.
    cmd.current_dir(dir);
    if offset > 0.0 {
        cmd.args(["-ss", &format!("{offset:.6}")]);
    }
    cmd.args(["-f", "concat", "-safe", "1", "-i", &manifest_name]);
    if let Some(seconds) = limit {
        cmd.args(["-t", &format!("{seconds:.4}")]);
    }
    cmd.args([
        "-map",
        "0:v:0",
        "-map",
        "0:a?",
        "-c",
        "copy",
        "-movflags",
        "+faststart",
        "-n",
    ]);
    for (index, label) in labels.iter().enumerate() {
        audio_metadata(&mut cmd, index, label);
    }
    cmd.arg(&tmp.0);
    run(cmd, 1800, &Cancel::default(), |_| {})?;
    publish_capture(tools, &tmp, out, None)
}

fn save_snapshot(tools: &Tools, out: &Path, snapshot: &Snapshot, labels: &[String]) -> Result<()> {
    let tmp = Temp(out.with_file_name(format!(".zipline-{}.mp4", uid())));
    let mut cmd = tools.ffmpeg();
    // A pipe is not seekable. Shift the absolute cluster clock and let the MP4
    // edit list hide preroll while retaining the keyframe needed to decode it.
    cmd.args([
        "-copyts",
        "-itsoffset",
        &format!("-{:.3}", snapshot.start_ms as f64 / 1000.0),
        "-f",
        "matroska",
        "-i",
        "pipe:0",
        "-map",
        "0:v:0",
        "-map",
        "0:a?",
        "-c",
        "copy",
        "-movflags",
        "+faststart",
        "-n",
    ]);
    for (index, label) in labels.iter().enumerate() {
        audio_metadata(&mut cmd, index, label);
    }
    cmd.arg(&tmp.0);
    run_with_input(
        cmd,
        1800,
        &Cancel::default(),
        |_| {},
        Some(&|pipe| snapshot.write_to(pipe)),
    )?;
    publish_capture(tools, &tmp, out, Some((labels.len(), snapshot.duration_ms)))?;
    Ok(())
}

fn publish_capture(
    tools: &Tools,
    tmp: &Temp,
    out: &Path,
    expected: Option<(usize, u64)>,
) -> Result<f64> {
    let info = tools.probe(&tmp.0, &Cancel::default())?;
    if let Some((tracks, millis)) = expected {
        ensure!(
            info.audio.len() == tracks && (info.duration - millis as f64 / 1000.).abs() < 0.25,
            "The saved replay was incomplete. Try again."
        );
    }
    ensure!(
        info.duration > 0.0 && info.video == "h264",
        "No playable frames in capture."
    );
    if fs::hard_link(&tmp.0, out).is_err() {
        copy_unique(&tmp.0, out)?;
    }
    Ok(info.duration)
}
struct ForgetOnError(Option<PathBuf>);
impl Drop for ForgetOnError {
    fn drop(&mut self) {
        if let Some(dir) = self.0.take() {
            let _ = fs::remove_dir_all(dir);
        }
    }
}
// Display metadata only. Never use a parsed title as an upload receipt, a
// local/cloud link or permission to delete or automatically upload a file.
pub(crate) fn game_from_name(name: &str) -> Option<&str> {
    let mut stem = name.strip_suffix(".mp4")?;
    // Work from the right so punctuation and " - " in a title are preserved.
    // Edits can themselves be cut from an exported highlight.
    loop {
        let (base, id) = stem.rsplit_once(' ')?;
        if !id.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        match id.len() {
            5 => {
                let (prefix, time) = base.rsplit_once(' ')?;
                let (prefix, day) = prefix.rsplit_once(' ')?;
                let stamp = format!("{day} {time}");
                let fmt = "%Y-%m-%d %H-%M-%S";
                let date = chrono::NaiveDateTime::parse_from_str(&stamp, fmt).ok()?;
                if stamp.len() != 19 || date.format(fmt).to_string() != stamp {
                    return None;
                }
                let game = prefix.strip_suffix(" replay").unwrap_or(prefix);
                return (game == safe_name(game) && !game.eq_ignore_ascii_case("Capture"))
                    .then_some(game);
            }
            32 => {
                let (source, number) = base.rsplit_once(" - Highlight ")?;
                let n = number.parse::<usize>().ok()?;
                if !(1..=200).contains(&n) || format!("{n:02}") != number {
                    return None;
                }
                stem = source;
            }
            6 => {
                let (source, preset) = base.rsplit_once(" - ")?;
                if !matches!(preset, "original" | "high" | "balanced" | "compact" | "discord" | "custom") {
                    return None;
                }
                stem = source;
            }
            _ => return None,
        }
    }
}

pub struct Capture {
    auto_token: Option<String>,
    child: Child,
    dir: PathBuf,
    config: Config,
    started: u64,
    clock: Instant,
    encoder: String,
    path: VideoPath,
    buffer: Option<Buffer>,
    stop_audio: Cancel,
    problem: Arc<Mutex<String>>,
    #[cfg(windows)]
    _job: std::os::windows::io::OwnedHandle,
    last_pruned: f64,
    bookmarks: Vec<f64>,
}
impl Drop for Capture {
    fn drop(&mut self) {
        self.stop_audio.store(true, Ordering::Release);
        if self.child.try_wait().ok().flatten().is_none() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}
impl Capture {
    #[cfg(test)]
    fn start(tools: &Tools, cache: &Path, cfg: Config, filter: Option<&str>) -> Result<Self> {
        Self::start_with_settings(tools, cache, cfg, filter, &Value::Null)
    }

    fn start_with_settings(
        tools: &Tools,
        cache: &Path,
        cfg: Config,
        filter: Option<&str>,
        settings: &Value,
    ) -> Result<Self> {
        Self::start_checked(tools, cache, cfg, filter, settings, || Ok(()))
    }

    fn start_checked(
        tools: &Tools,
        cache: &Path,
        mut cfg: Config,
        filter: Option<&str>,
        settings: &Value,
        check: impl Fn() -> Result<()>,
    ) -> Result<Self> {
        validate_audio_config(&cfg)?;
        validate_game_only(&cfg)?;
        ensure!(
            (1..=MAX_BUFFER_SECONDS).contains(&cfg.seconds),
            "Replay length must be between 1 and 300 seconds."
        );
        cfg.buffer_seconds = buffer_budget(cfg.seconds, settings);
        cfg.mbps = cfg.mbps.clamp(1, 100);
        ensure!(
            matches!(cfg.fps, 24 | 30 | 60 | 90 | 120)
                && matches!(cfg.height, 360 | 480 | 720 | 1080 | 1440 | 2160),
            "Unsupported capture settings."
        );
        let codec = tools.encoder(&cfg.encoder)?;
        let preferred = if filter.is_some() {
            VideoPath::Cpu
        } else {
            VideoPath::preferred(&codec)
        };
        start_buffer(replay::budget(&cfg), |budget| {
            start_video(preferred, |path| {
                check()?;
                Self::start_attempt(
                    tools,
                    cache,
                    cfg.clone(),
                    filter,
                    &codec,
                    path,
                    budget,
                    &check,
                )
            })
        })
    }

    fn start_attempt(
        tools: &Tools,
        cache: &Path,
        cfg: Config,
        filter: Option<&str>,
        codec: &str,
        path: VideoPath,
        budget: Option<usize>,
        check: &impl Fn() -> Result<()>,
    ) -> Result<Self> {
        #[cfg(windows)]
        let game_pid = resolve_game_pid(&cfg)?;
        let dir = cache.join(format!("capture-{}", uid()));
        let mut cleanup = ForgetOnError(None);
        let work = if budget.is_some() {
            ensure!(cfg.replay, "Only instant replay can use a memory buffer.");
            cache
        } else {
            fs::create_dir(&dir)?;
            cleanup.0 = Some(dir.clone());
            fs::write(
                dir.join("mode"),
                if cfg.replay { "replay" } else { "record" },
            )?;
            fs::write(dir.join("config.json"), serde_json::to_vec(&cfg)?)?;
            if !cfg.replay {
                write_bookmarks(&dir, &[])?;
            }
            &dir
        };
        check()?;
        let epoch = Instant::now();
        let started = now();
        let source = match filter {
            Some(s) => s.to_owned(),
            None => graph(&cfg, path)?,
        };
        let mut child = capture_command(tools, work, &cfg, &source, codec, path, budget.is_some())
            .spawn()
            .context("Cannot start the capture encoder.")?;
        #[cfg(windows)]
        let _job = crate::windows::guard_process(&mut child)?;
        let problem = Arc::new(Mutex::new(String::new()));
        let errors = problem.clone();
        let mut stderr = child.stderr.take().unwrap();
        thread::spawn(move || {
            let mut buf = [0u8; 1024];
            while let Ok(n) = stderr.read(&mut buf) {
                if n == 0 {
                    break;
                }
                let mut s = errors.lock();
                if s.len() < 2000 {
                    s.push_str(&String::from_utf8_lossy(&buf[..n]));
                }
            }
        });
        let mut rec = Self {
            auto_token: None,
            child,
            dir,
            config: cfg,
            started,
            clock: epoch,
            encoder: codec.to_owned(),
            path,
            buffer: None,
            #[cfg(windows)]
            _job,
            stop_audio: Cancel::default(),
            problem,
            last_pruned: -1.,
            bookmarks: Vec::new(),
        };
        if let Some(limit) = budget {
            let stream = rec.child.stdout.take().context("Missing replay output.")?;
            rec.buffer = Some(
                Buffer::read_from(stream, rec.config.buffer_seconds, limit)
                    .map_err(|e| EncoderStartup(e.to_string()))?,
            );
        }
        check()?;
        if has_audio(&rec.config) {
            #[cfg(windows)]
            crate::audio::feed(
                rec.child.stdin.take().unwrap(),
                rec.config.system,
                rec.config.mic,
                rec.stop_audio.clone(),
                rec.problem.clone(),
                game_pid,
                rec.config.mic_device.clone(),
                rec.config.output_device.clone(),
                epoch,
                rec.config.extra_audio.clone(),
                rec.config.mic_volume,
            )?;
            #[cfg(not(windows))]
            bail!("WASAPI requires Windows.");
        }
        // Opening the muxer verifies a real frame reached the encoder. This also catches
        // invalid QSV/NVENC/AMF settings before presenting an active recording timer.
        let start = Instant::now();
        loop {
            check()?;
            if rec.child.try_wait()?.is_some() {
                return Err(
                    EncoderStartup(format!("Capture could not start. {}", rec.error())).into(),
                );
            }
            let ready = match &rec.buffer {
                Some(buffer) => buffer.ready().map_err(|e| EncoderStartup(e.to_string()))?,
                None => rec.dir.join("part00000000.mkv").exists(),
            };
            if ready {
                break;
            }
            if start.elapsed() > Duration::from_secs(8) {
                return Err(EncoderStartup(format!(
                    "No frames received. Make sure the window is visible. {}",
                    rec.error()
                ))
                .into());
            }
            thread::sleep(Duration::from_millis(60));
        }
        check()?;
        // The aligned stream includes the device startup interval. Bookmarks
        // must use that same origin, even when the first packets arrive late.
        if !(has_audio(&rec.config) || rec.config.replay) {
            rec.started = now();
            rec.clock = Instant::now();
        }
        cleanup.0 = None;
        Ok(rec)
    }
    fn error(&self) -> String {
        let problem = self.problem.lock();
        if problem.is_empty() {
            "Check the selected window and encoder, or try a visible monitor.".into()
        } else {
            problem.trim().chars().take(450).collect()
        }
    }
    pub fn status(&self) -> Value {
        json!({"automatic":self.auto_token.is_some(),"started":self.started,"config":self.config,"encoder":self.encoder,"pipeline":self.path.format(),"name":self.config.source_name,"replay":self.config.replay,"buffer":if self.buffer.is_some() {"memory"} else {"disk"},"bufferSeconds":self.config.buffer_seconds,"bookmarks":self.bookmarks})
    }
    fn output(&self, folder: &Path, replay: bool) -> PathBuf {
        let game = if self.config.game.trim().is_empty() {
            "Capture"
        } else {
            &self.config.game
        };
        folder.join(format!(
            "{} {}{} {}.mp4",
            safe_name(game),
            if replay { "replay " } else { "" },
            chrono::Local::now().format("%Y-%m-%d %H-%M-%S"),
            &uid()[..5]
        ))
    }
    fn prune(&mut self) {
        if !self.config.replay || self.buffer.is_some() {
            return;
        }
        let rows = parts(&self.dir);
        let Some(last) = rows.last() else { return };
        let cut = retention_cut(last.end, self.config.buffer_seconds);
        prune_rows(&self.dir, &rows, cut, &mut self.last_pruned);
    }
}

fn retention_cut(last_end: f64, buffer_seconds: u32) -> f64 {
    // Keep extra segments while the open segment finishes after a keypress.
    last_end - buffer_seconds as f64 - 6.0
}

fn prune_rows(dir: &Path, rows: &[Segment], cut: f64, last_pruned: &mut f64) {
    for row in rows {
        // Retain the segment crossing the cutoff: its keyframe is needed to
        // start a replay at the requested time. Segment granularity is bounded
        // by the encoder's two-second keyframe interval.
        if row.end <= cut
            && row.end > *last_pruned
            && fs::remove_file(dir.join(&row.name)).is_ok()
        {
            *last_pruned = row.end
        }
    }
}

impl Capture {
    fn bookmark(&mut self) -> Result<Value> {
        validate_bookmark_config(&self.config)?;
        let at = self.clock.elapsed().as_secs_f64();
        let mut next = self.bookmarks.clone();
        let added = add_bookmark(&mut next, at)?;
        if added {
            write_bookmarks(&self.dir, &next)?;
            self.bookmarks = next;
        }
        Ok(json!({"added":added,"at":at,"bookmarks":self.bookmarks}))
    }

    #[cfg(test)]
    fn replay(&mut self, tools: &Tools, folder: &Path) -> Result<PathBuf> {
        if let Some(buffer) = &self.buffer {
            let snapshot = buffer.snapshot(self.config.seconds, self.config.fps, false)?;
            let out = self.output(folder, true);
            save_snapshot(tools, &out, &snapshot, &audio_labels(&self.config))?;
            return Ok(out);
        }
        self.replay_from_disk(tools, folder, None)
    }

    fn replay_from_disk(
        &mut self,
        tools: &Tools,
        folder: &Path,
        requested: Option<u32>,
    ) -> Result<PathBuf> {
        let strict = requested.is_some();
        let seconds = requested.unwrap_or(self.config.seconds);
        ensure!(
            seconds <= self.config.buffer_seconds,
            "Choose a shorter replay."
        );
        // Wait for the open keyframe segment so the event at the hotkey isn't lost.
        let first = retained_parts(&self.dir);
        let last_end = first.last().map(|s| s.end).unwrap_or_default();
        let start = Instant::now();
        let rows = loop {
            let rows = retained_parts(&self.dir);
            if rows.last().is_some_and(|s| s.end > last_end) {
                break rows;
            }
            if start.elapsed() > Duration::from_secs(8) || self.child.try_wait()?.is_some() {
                bail!("No fresh video frames. Restore the window and try again.")
            }
            thread::sleep(Duration::from_millis(100));
        };
        let end = rows.last().unwrap().end;
        let event = (end - start.elapsed().as_secs_f64()).clamp(last_end.max(0.1), end.max(0.1));
        let selected = select_replay_rows(&rows, event, seconds, strict)?;
        let first = selected
            .first()
            .context("No video is available for this replay yet.")?;
        let out = self.output(folder, true);
        let available = ((event + 0.20).min(end) - first.start).max(0.1);
        let length = available.min(seconds as f64);
        let offset = (available - length).max(0.0);
        assemble_with_config(
            tools,
            &self.dir,
            &selected,
            &out,
            offset,
            Some(length),
            Some(&self.config),
        )?;
        Ok(out)
    }
    #[cfg(test)]
    fn close(self, tools: &Tools, folder: &Path, save: bool) -> Result<Option<PathBuf>> {
        let dir = self.dir.clone();
        let finished = self.close_with_bookmarks(tools, folder, save)?;
        if finished.is_some() {
            fs::remove_dir_all(dir)?;
        }
        Ok(finished.map(|(file, _)| file))
    }

    fn close_with_bookmarks(
        mut self,
        tools: &Tools,
        folder: &Path,
        save: bool,
    ) -> Result<Option<(PathBuf, Vec<f64>)>> {
        self.stop_audio.store(true, Ordering::Release);
        if let Some(mut stdin) = self.child.stdin.take() {
            let _ = stdin.write_all(b"q\n");
        }
        let start = Instant::now();
        while self.child.try_wait()?.is_none() {
            if start.elapsed() > Duration::from_secs(8) {
                let _ = self.child.kill();
                let _ = self.child.wait();
                break;
            }
            thread::sleep(Duration::from_millis(80));
        }
        if self.buffer.is_some() {
            return Ok(None);
        }
        if !save {
            fs::remove_dir_all(&self.dir)?;
            return Ok(None);
        }
        let rows = parts(&self.dir);
        let out = self.output(folder, false);
        write_output_name(&self.dir, &out)?;
        let duration = assemble_with_config(
            tools,
            &self.dir,
            &rows,
            &out,
            0.0,
            None,
            Some(&self.config),
        )
        .with_context(|| format!("Recovery files are in {}", self.dir.display()))?;
        let bookmarks = sanitize_bookmarks(self.bookmarks.iter().copied(), duration);
        Ok(Some((out, bookmarks)))
    }
}

fn validate_auto_config(cfg: &Config, expected: &Value) -> Result<()> {
    validate_audio_config(cfg)?;
    let policy = crate::core::auto_policy(expected)?;
    let game = policy.mode == "game";
    let source = if game { "hwnd:" } else { "hmonitor:" };
    ensure!(
        policy.enabled
            && cfg.replay
            && cfg.source.starts_with(source)
            && cfg.system == policy.sound
            && cfg.mic == policy.mic
            && cfg.game_only == (game && policy.sound),
        "Automatic replay settings changed."
    );
    Ok(())
}

impl Core {
    pub(crate) fn start_auto_replay(
        &self,
        cfg: Config,
        expected: &Value,
        validate: impl Fn() -> bool,
    ) -> Result<String> {
        let mut lock = self.capture.lock();
        ensure!(lock.is_none(), "Stop the current capture first.");
        self.cancel_mic_test();
        validate_auto_config(&cfg, expected)?;
        let expected_mic = cfg.mic.then(|| cfg.mic_device.clone());
        let expected_output = (cfg.system && !cfg.game_only).then(|| cfg.output_device.clone());
        let expected_extra = cfg.extra_audio.clone();
        let expected_mic_volume = cfg.mic_volume;
        let check = || -> Result<()> {
            ensure!(!self.closing.load(Ordering::Acquire), "ZP control is closing.");
            ensure!(validate(), "The game or capture source changed.");
            ensure!(
                self.data.lock().settings["autoReplay"] == *expected,
                "Automatic replay settings changed."
            );
            if let Some(expected) = &expected_mic {
                ensure!(
                    self.data.lock().settings["capture"]["micDevice"]
                        .as_str()
                        .unwrap_or_default()
                        == expected.as_str(),
                    "Automatic replay settings changed."
                );
            }
            if let Some(expected) = &expected_output {
                ensure!(
                    self.data.lock().settings["capture"]["outputDevice"]
                        .as_str()
                        .unwrap_or_default()
                        == expected.as_str(),
                    "Automatic replay settings changed."
                );
            }
            let saved = self.data.lock();
            let actual_mic_volume = match saved.settings["capture"].get("micVolume") {
                Some(value) => value
                    .as_u64()
                    .context("Automatic replay settings changed.")?,
                None => 100,
            };
            ensure!(
                (0..=200).contains(&actual_mic_volume)
                    && actual_mic_volume == u64::from(expected_mic_volume),
                "Automatic replay settings changed."
            );
            let actual_extra = match saved.settings["capture"].get("extraAudio") {
                Some(value) => serde_json::from_value::<Vec<AudioDevice>>(value.clone())
                    .context("Automatic replay settings changed.")?,
                None => Vec::new(),
            };
            ensure!(actual_extra == expected_extra, "Automatic replay settings changed.");
            Ok(())
        };
        let settings = self.data.lock().settings.clone();
        ensure!(settings["autoReplay"] == *expected, "Automatic replay settings changed.");
        check()?;
        let mut rec = Capture::start_checked(
            &self.tools, &self.cache, cfg, None, &settings, check,
        )?;
        let token = uid();
        rec.auto_token = Some(token.clone());
        let info = rec.status();
        *lock = Some(rec);
        drop(lock);
        (self.event)("capture", info.clone());
        self.notify("Automatic replay started", info["name"].as_str().unwrap_or_default());
        Ok(token)
    }

    pub(crate) fn auto_replay_token(&self) -> Option<String> {
        self.capture.lock().as_ref()?.auto_token.clone()
    }

    pub(crate) fn stop_auto_replay(&self, token: &str) -> Result<bool> {
        let mut lock = self.capture.lock();
        if lock.as_ref().and_then(|rec| rec.auto_token.as_deref()) != Some(token) {
            return Ok(false);
        }
        let rec = lock.take().unwrap();
        let game = rec.config.game.clone();
        let result = rec.close_with_bookmarks(&self.tools, &self.clips, false);
        drop(lock);
        (self.event)("capture", Value::Null);
        self.notify("Replay stopped", &game);
        result?;
        Ok(true)
    }

    pub fn capture_action(&self, action: &str, v: &Value) -> Result<Value> {
        if action == "sources" {
            #[cfg(windows)]
            return Ok(crate::windows::sources());
            #[cfg(not(windows))]
            return Ok(json!([]));
        }
        let mut lock = if action == "replay" {
            self.capture
                .try_lock()
                .context("A replay is already being saved.")?
        } else {
            self.capture.lock()
        };
        match action {
            "captureState" => return Ok(lock.as_ref().map(Capture::status).unwrap_or_default()),
            "record" => {
                ensure!(lock.is_none(), "Stop the current capture first.");
                self.cancel_mic_test();
                let cfg: Config = serde_json::from_value(v.clone())?;
                let settings = self.data.lock().settings.clone();
                #[cfg(windows)]
                let cfg = crate::windows::name_selected_game(cfg, &settings);
                #[cfg(windows)]
                ensure!(
                    crate::windows::sources()
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|a| a["id"] == cfg.source && a["name"] == cfg.source_name),
                    "This source changed. Refresh and select it again."
                );
                ensure!(!self.closing.load(Ordering::Acquire), "ZP control is closing.");
                let automatic = cfg.encoder == "auto" && self.tools.encoders().len() > 1;
                let c = match Capture::start_with_settings(
                    &self.tools,
                    &self.cache,
                    cfg.clone(),
                    None,
                    &settings,
                ) {
                    Err(_) if automatic => {
                        self.note("Recording didn't start. Trying again with different settings.");
                        Capture::start_with_settings(
                            &self.tools,
                            &self.cache,
                            Config {
                                encoder: "libx264".into(),
                                ..cfg
                            },
                            None,
                            &settings,
                        )?
                    }
                    other => other?,
                };
                let info = c.status();
                *lock = Some(c);
                drop(lock);
                (self.event)("capture", info.clone());
                self.notify(
                    if info["replay"] == true {
                        "Replay started"
                    } else {
                        "Recording started"
                    },
                    info["name"].as_str().unwrap_or_default(),
                );
                return Ok(info);
            }
            "replay" => {
                let _saving = self
                    .replay_save
                    .try_lock()
                    .context("A replay is already being saved.")?;
                ensure!(
                    !self.closing.load(Ordering::Acquire),
                    "ZP control is closing."
                );
                let rec = lock.as_mut().context("Start instant replay first.")?;
                let press = rec.clock.elapsed().as_millis() as u64;
                let seconds = replay_request_seconds(v, &rec.config)?;
                let game = rec.config.game.clone();
                let file = if let Some(buffer) = &rec.buffer {
                    let snapshot = buffer.at_press(
                        seconds.unwrap_or(rec.config.seconds),
                        rec.config.fps,
                        seconds.is_some(),
                        press,
                    )?;
                    let labels = audio_labels(&rec.config);
                    let out = rec.output(&self.clips, true);
                    // This command already runs on a worker. Release capture for
                    // status, stop and game exit before starting the remux.
                    drop(lock);
                    save_snapshot(&self.tools, &out, &snapshot, &labels)?;
                    out
                } else {
                    let out = rec.replay_from_disk(&self.tools, &self.clips, seconds)?;
                    drop(lock);
                    out
                };
                self.finish_replay(&file, &game)?;
                return Ok(json!(file));
            }
            "bookmark" | "addBookmark" => {
                let result = lock
                    .as_mut()
                    .context("Start a full recording first.")?
                    .bookmark()?;
                let status = lock.as_ref().map(Capture::status).unwrap_or_default();
                drop(lock);
                (self.event)("capture", status);
                return Ok(result);
            }
            "stopCapture" => {
                if !v.is_null() {
                    let started = v.get("started").and_then(Value::as_u64);
                    let matches = v.get("replayOnly") == Some(&Value::Bool(true))
                        && lock.as_ref().is_some_and(|cap| {
                            cap.config.replay && Some(cap.started) == started
                        });
                    if !matches {
                        return Ok(Value::Null);
                    }
                }
                let rec = lock.take().context("No active capture.")?;
                let save = !rec.config.replay;
                let game = rec.config.game.clone();
                let dir = rec.dir.clone();
                let result = rec.close_with_bookmarks(&self.tools, &self.clips, save);
                drop(lock);
                (self.event)("capture", Value::Null);
                if let Some((file, bookmarks)) = result? {
                    self.ingest_recording(file.clone(), &game, bookmarks)?;
                    fs::remove_dir_all(dir)?;
                    self.notify(
                        "Recording saved",
                        &file.file_name().unwrap_or_default().to_string_lossy(),
                    );
                } else {
                    self.notify("Replay stopped", &game);
                }
            }
            _ => bail!("Unknown capture command."),
        }
        Ok(Value::Null)
    }

    fn finish_replay(&self, file: &Path, game: &str) -> Result<()> {
        self.ingest_clip(file, game, crate::core::SavedClip::Replay)?;
        (self.event)("replaySaved", Value::Null);
        self.notify(
            "Replay saved",
            &file.file_name().unwrap_or_default().to_string_lossy(),
        );
        Ok(())
    }

    // Only folders created by this app and left by a previous process are passed here.
    pub fn recover_capture(&self, dir: &Path) -> Result<()> {
        let Some(suffix) = dir
            .file_name()
            .and_then(|s| s.to_str())
            .and_then(|n| n.strip_prefix("capture-"))
        else {
            return Ok(());
        };
        if suffix.len() != 32
            || !suffix.bytes().all(|c| c.is_ascii_hexdigit())
            || dir.parent() != Some(&self.cache)
            || !dir.symlink_metadata()?.is_dir()
        {
            return Ok(());
        }
        let mode = fs::read_to_string(dir.join("mode")).unwrap_or_default();
        if mode == "replay" {
            fs::remove_dir_all(dir)?;
            return Ok(());
        }
        if mode != "record" {
            return Ok(());
        }
        let rows = parts(dir);
        let out = read_output_name(dir)
            .map(|name| self.clips.join(name))
            .unwrap_or_else(|| self.clips.join(format!("Recovered {}.mp4", &suffix[..12])));
        if rows.is_empty() && !out.exists() {
            return Ok(());
        }
        let config = read_config(dir);
        let game = config
            .as_ref()
            .map(|cfg| cfg.game.clone())
            .unwrap_or_default();
        let duration = if out.exists() {
            self.tools.probe(&out, &Cancel::default())?.duration
        } else {
            assemble_with_config(&self.tools, dir, &rows, &out, 0.0, None, config.as_ref())?
        };
        let bookmarks = sanitize_bookmarks(read_bookmarks(dir), duration);
        self.ingest_recording(out, &game, bookmarks)?;
        fs::remove_dir_all(dir)?;
        self.notify(
            "Recording recovered",
            "The parts we could recover are in your Library.",
        );
        Ok(())
    }
    pub fn capture_tick(&self) {
        let Some(mut c) = self.capture.try_lock() else {
            return;
        };
        let Some(rec) = c.as_mut() else { return };
        if rec.child.try_wait().ok().flatten().is_some() {
            let rec = c.take().unwrap();
            let problem = rec.error();
            let game = rec.config.game.clone();
            let save = !rec.config.replay;
            let dir = rec.dir.clone();
            let result = rec.close_with_bookmarks(&self.tools, &self.clips, save);
            drop(c);
            let mut message = problem.clone();
            let finished = (|| -> Result<()> {
                if let Some((out, bookmarks)) = result? {
                    self.ingest_recording(out, &game, bookmarks)?;
                    fs::remove_dir_all(&dir)?;
                    message = "Recording saved.".into();
                }
                Ok(())
            })();
            if let Err(error) = finished {
                message = format!("{error:#}");
            }
            (self.event)("capture", Value::Null);
            self.note(&format!("Capture ended. {message}"));
            self.notify("Capture ended", &message);
        } else {
            rec.prune()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device(kind: &str, name: &str) -> AudioDevice {
        AudioDevice {
            kind: kind.into(),
            name: name.into(),
        }
    }

    fn exited_capture(dir: &Path, replay: bool, started: u64, automatic: bool) -> Result<Capture> {
        fs::create_dir(dir)?;
        let mut command = Command::new(if cfg!(windows) { "cmd" } else { "true" });
        if cfg!(windows) {
            command.args(["/C", "exit 0"]);
        }
        let mut child = command.spawn()?;
        #[cfg(windows)]
        let job = crate::windows::guard_process(&mut child)?;
        child.wait()?;
        Ok(Capture {
            auto_token: automatic.then(|| "automatic".into()),
            child,
            dir: dir.to_path_buf(),
            config: Config {
                replay,
                ..Config::default()
            },
            started,
            clock: Instant::now(),
            encoder: "test".into(),
            path: VideoPath::Cpu,
            buffer: None,
            #[cfg(windows)]
            _job: job,
            stop_audio: Cancel::default(),
            problem: Arc::new(Mutex::new(String::new())),
            last_pruned: -1.,
            bookmarks: Vec::new(),
        })
    }

    #[test]
    fn additional_audio_validates_devices_counts_and_primary_conflicts() -> Result<()> {
        assert!(validate_extra_audio(&[]).is_ok());
        assert!(validate_extra_audio(&[device("input", "Aux Mic")]).is_ok());
        assert!(validate_extra_audio(&[device("output", "Aux Mix")]).is_ok());
        for invalid in [
            device("system", "Aux"),
            device("input", ""),
            device("input", "   "),
            device("input", "Bad\nName"),
            device("input", &"x".repeat(513)),
        ] {
            assert!(validate_extra_audio(&[invalid]).is_err());
        }
        let extras = (0..7)
            .map(|index| device("input", &format!("Mic {index}")))
            .collect::<Vec<_>>();
        assert!(validate_extra_audio(&extras).is_err());
        let duplicate = vec![device("input", "Same"), device("input", "Same")];
        assert!(validate_extra_audio(&duplicate).is_err());
        let distinct_kinds = vec![device("input", "Same"), device("output", "Same")];
        assert!(validate_extra_audio(&distinct_kinds).is_ok());
        assert!(validate_extra_audio(&[device("input", &"é".repeat(512))]).is_err());

        let extras_only = Config {
            system: false,
            mic: false,
            extra_audio: vec![device("input", "Aux Mic"), device("output", "Aux Mix")],
            ..Config::default()
        };
        validate_audio_config(&extras_only)?;
        assert!(has_audio(&extras_only));
        assert!(!has_audio(&Config {
            system: false,
            mic: false,
            ..Config::default()
        }));

        let mut duplicate = extras_only.clone();
        duplicate.mic = true;
        duplicate.mic_device = "Aux Mic".into();
        assert!(validate_audio_config(&duplicate).is_err());
        duplicate.mic = false;
        validate_audio_config(&duplicate)?;
        duplicate.system = true;
        duplicate.output_device = "Aux Mix".into();
        assert!(validate_audio_config(&duplicate).is_err());
        duplicate.system = false;
        validate_audio_config(&duplicate)?;
        duplicate.system = true;
        duplicate.game_only = true;
        validate_audio_config(&duplicate)?;

        duplicate.game_only = false;
        duplicate.system = false;
        duplicate.mic_device = "Bad\0Mic".into();
        assert!(validate_audio_config(&duplicate).is_err());
        duplicate.mic_device.clear();
        duplicate.output_device = "Bad\nOutput".into();
        assert!(validate_audio_config(&duplicate).is_err());
        Ok(())
    }

    #[test]
    fn additional_audio_labels_and_command_graphs_preserve_track_order() -> Result<()> {
        let mut cfg = Config {
            source: "hmonitor:1".into(),
            output_device: "Speakers".into(),
            mic: true,
            mic_device: "Desk Mic".into(),
            extra_audio: vec![device("input", "Aux Mic"), device("output", "Aux Mix")],
            ..Config::default()
        };
        assert_eq!(
            audio_labels(&cfg),
            vec!["Speakers", "Desk Mic", "Aux Mic", "Aux Mix"]
        );
        let tools = Tools::from_dir(Path::new(""));
        let cmd = capture_command(
            &tools,
            Path::new(""),
            &cfg,
            "testsrc2=size=64x64:rate=24,format=yuv420p[v]",
            "libx264",
            VideoPath::Cpu,
            false,
        );
        let args = cmd
            .get_args()
            .map(|arg| arg.to_string_lossy())
            .collect::<Vec<_>>();
        assert!(args.windows(2).any(|pair| pair == ["-ac", "8"]));
        let graphs = args
            .windows(2)
            .filter(|pair| pair[0] == "-filter_complex")
            .map(|pair| pair[1].to_string())
            .collect::<Vec<_>>();
        assert_eq!(graphs.len(), 2);
        assert_eq!(
            graphs[1],
            "[0:a]asplit=4[s0][s1][s2][s3];[s0]pan=stereo|c0=c0|c1=c1[a0];[s1]pan=stereo|c0=c2|c1=c3[a1];[s2]pan=stereo|c0=c4|c1=c5[a2];[s3]pan=stereo|c0=c6|c1=c7[a3]"
        );
        for (index, label) in audio_labels(&cfg).iter().enumerate() {
            let tag = format!("-metadata:s:a:{index}");
            let title = format!("title={label}");
            assert!(args.windows(2).any(|pair| pair == [tag.as_str(), title.as_str()]));
        }

        cfg.system = false;
        cfg.mic = false;
        cfg.extra_audio = vec![device("output", "Aux Mix")];
        let single = capture_command(
            &tools,
            Path::new(""),
            &cfg,
            "testsrc2=size=64x64:rate=24,format=yuv420p[v]",
            "libx264",
            VideoPath::Cpu,
            false,
        );
        let args = single
            .get_args()
            .map(|arg| arg.to_string_lossy())
            .collect::<Vec<_>>();
        assert!(args.windows(2).any(|pair| pair == ["-ac", "2"]));
        assert!(args.windows(2).any(|pair| pair == ["-map", "0:a:0"]));
        assert_eq!(
            args.windows(2)
                .filter(|pair| pair[0] == "-filter_complex")
                .count(),
            1
        );
        assert!(graph(&cfg, VideoPath::Cpu)?.contains("RTCSTART"));

        cfg.system = true;
        cfg.mic = true;
        cfg.extra_audio = (0..6)
            .map(|index| device("input", &format!("Aux {index}")))
            .collect();
        validate_audio_config(&cfg)?;
        let eight = capture_command(
            &tools,
            Path::new(""),
            &cfg,
            "testsrc2=size=64x64:rate=24,format=yuv420p[v]",
            "libx264",
            VideoPath::Cpu,
            false,
        );
        let args = eight
            .get_args()
            .map(|arg| arg.to_string_lossy())
            .collect::<Vec<_>>();
        assert!(args.windows(2).any(|pair| pair == ["-ac", "16"]));
        let graph = args
            .windows(2)
            .filter(|pair| pair[0] == "-filter_complex")
            .nth(1)
            .map(|pair| pair[1].to_string())
            .unwrap();
        assert!(graph.starts_with("[0:a]asplit=8[s0][s1][s2][s3][s4][s5][s6][s7];"));
        assert!(graph.contains("[s7]pan=stereo|c0=c14|c1=c15[a7]"));
        Ok(())
    }

    #[test]
    fn display_and_window_capture_use_even_widths_at_every_resolution() -> Result<()> {
        for (height, width) in [
            (360, 640),
            (480, 854),
            (720, 1280),
            (1080, 1920),
            (1440, 2560),
            (2160, 3840),
        ] {
            for source in ["hmonitor:11", "hwnd:10"] {
                let cfg = Config {
                    source: source.into(),
                    height,
                    replay: true,
                    ..Config::default()
                };
                let filter = graph(&cfg, VideoPath::Cpu)?;
                assert!(filter.contains(&format!(":width={width}:height={height}:")));
            }
        }
        Ok(())
    }

    #[test]
    fn hardware_capture_keeps_frames_on_device_and_preserves_output_cadence() -> Result<()> {
        let cfg = Config {
            source: "hwnd:10".into(),
            fps: 120,
            height: 1440,
            system: false,
            ..Config::default()
        };
        let tools = Tools::from_dir(Path::new(""));
        for (enc, fmt, stage) in [
            (
                "h264_nvenc",
                "d3d11",
                "setparams=range=limited:colorspace=bt470bg",
            ),
            (
                "h264_amf",
                "d3d11",
                "setparams=range=limited:colorspace=bt470bg",
            ),
            (
                "h264_qsv",
                "qsv",
                "hwmap=derive_device=qsv:mode=read+direct,format=qsv,vpp_qsv=format=nv12",
            ),
            (
                "libx264",
                "yuv420p",
                "hwdownload,format=bgra,fps=120,format=yuv420p",
            ),
        ] {
            let path = VideoPath::preferred(enc);
            let graph = graph(&cfg, path)?;
            assert!(
                graph.contains("width=2560:height=1440:resize_mode=scale_aspect:max_framerate=120")
            );
            assert!(graph.contains("fps=120"));
            assert!(graph.contains(stage));
            assert_eq!(graph.contains("hwdownload"), enc == "libx264");
            let cmd = capture_command(&tools, Path::new(""), &cfg, &graph, enc, path, false);
            let args = cmd
                .get_args()
                .map(|a| a.to_string_lossy())
                .collect::<Vec<_>>();
            assert!(args.windows(2).any(|p| p == ["-pix_fmt", fmt]));
            assert!(args.windows(2).any(|p| p == ["-c:v", enc]));
            assert!(args.windows(2).any(|p| p == ["-g", "240"]));
        }
        Ok(())
    }

    #[test]
    fn audio_and_video_share_an_epoch_but_use_independent_filter_graphs() -> Result<()> {
        let cfg = Config {
            source: "hmonitor:9".into(),
            system: true,
            mic: true,
            ..Config::default()
        };
        let video = graph(&cfg, VideoPath::Nvenc)?;
        assert!(video.contains("RTCSTART/1000000-"));
        assert!(video.contains("fps=60:start_time=0"));
        let cmd = capture_command(
            &Tools::from_dir(Path::new("")),
            Path::new(""),
            &cfg,
            &video,
            "h264_nvenc",
            VideoPath::Nvenc,
            false,
        );
        let args = cmd
            .get_args()
            .map(|a| a.to_string_lossy())
            .collect::<Vec<_>>();
        let graphs: Vec<_> = args
            .windows(2)
            .filter(|p| p[0] == "-filter_complex")
            .collect();
        assert_eq!(graphs.len(), 2);
        assert!(graphs[0][1].contains("gfxcapture") && !graphs[0][1].contains("asplit"));
        assert!(graphs[1][1].contains("asplit"));
        let silent = Config {
            system: false,
            mic: false,
            ..cfg
        };
        assert!(!graph(&silent, VideoPath::Nvenc)?.contains("RTCSTART"));
        Ok(())
    }

    #[test]
    fn only_a_failed_hardware_start_retries_with_cpu_conversion() -> Result<()> {
        let mut attempts = Vec::new();
        let fallback = start_video(VideoPath::Nvenc, |path| {
            attempts.push(path);
            if path == VideoPath::Nvenc {
                return Err(EncoderStartup("device unavailable".into()).into());
            }
            Ok(path)
        })?;
        assert_eq!(fallback, VideoPath::Cpu);
        assert_eq!(attempts, [VideoPath::Nvenc, VideoPath::Cpu]);
        attempts.clear();
        let result: Result<()> = start_video(VideoPath::QuickSync, |path| {
            attempts.push(path);
            bail!("The game window changed.")
        });
        assert!(result.is_err());
        assert_eq!(attempts, [VideoPath::QuickSync]);
        attempts.clear();
        let result: Result<()> = start_video(VideoPath::Cpu, |path| {
            attempts.push(path);
            Err(EncoderStartup("unavailable".into()).into())
        });
        assert!(result.is_err());
        assert_eq!(attempts, [VideoPath::Cpu]);
        Ok(())
    }

    fn segment(name: &str, start: f64, end: f64) -> Segment {
        Segment {
            name: name.into(),
            start,
            end,
        }
    }

    #[test]
    fn game_names_match_capture_recording_and_export_patterns_only() {
        let stamp = "2026-12-26 20-10-00 abcde";
        for game in ["Elite Dangerous", "Neon - Night #2", "Pokémon™", "A replay Story"] {
            for kind in ["", " replay"] {
                let stem = format!("{game}{kind} {stamp}");
                for tail in [
                    String::new(),
                    format!(" - Highlight 01 {}", uid()),
                    " - compact 42beef".to_string(),
                    format!(" - Highlight 127 {} - original abcdef", uid()),
                ] {
                    assert_eq!(game_from_name(&format!("{stem}{tail}.mp4")), Some(game));
                }
            }
        }
        for invalid in [
            format!("Capture replay {stamp}.mp4"),
            format!("Capture {stamp}.mp4"),
            format!(r"C:\personal\Game replay {stamp}.mp4"),
            format!("Home movie {stamp} - Highlight 00 {}.mp4", uid()),
            format!("Home movie {stamp} - unknown 123456.mp4"),
            format!("Game replay {stamp}.txt"),
            "My Holiday.mp4".into(),
            "Home - Highlight 01 abcdef.mp4".into(),
            "Test 2026-02-29 12-00-00 12345.mp4".into(),
            "Game replay 2026-12-26 12-00-00 1234z.mp4".into(),
            "Game replay 2026-12-26 12-00-00.mp4".into(),
        ] {
            assert_eq!(game_from_name(&invalid), None, "{invalid}");
        }
    }

    #[test]
    fn replay_saved_once_per_local_success_even_offline() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let events = Arc::new(Mutex::new(Vec::new()));
        let observed = events.clone();
        let app = Core::new(
            dir.path().join("data"),
            dir.path().join("videos"),
            Tools::from_dir(Path::new("")),
            Arc::new(move |topic, _| observed.lock().push(topic.to_owned())),
        )?;
        app.update_settings(&json!({"notify":false}))?;
        let first = app.clips.join("Game replay 2026-12-26 20-10-00 abcde.mp4");
        assert!(app.finish_replay(&first, "Game").is_err());
        assert!(app.capture_action("replay", &Value::Null).is_err());
        assert!(app.capture_action("bookmark", &Value::Null).is_err());
        let recording = app.clips.join("Recording.mp4");
        fs::write(&recording, b"recording")?;
        app.ingest_recording(recording, "Game", vec![1.0])?;
        let count = || events.lock().iter().filter(|t| *t == "replaySaved").count();
        assert_eq!(count(), 0);

        fs::write(&first, b"replay")?;
        app.finish_replay(&first, "Game")?;
        assert!(app.data.lock().jobs.is_empty());
        assert_eq!(app.data.lock().library.last().unwrap().capture_kind(), Some("replay"));
        assert_eq!(count(), 1);
        assert!(!events.lock().iter().any(|topic| topic == "notify"));

        // The listener controls sound. Muting it must not suppress the save event.
        app.update_settings(&json!({"notify":true,"replaySound":false,"autoUpload":false}))?;
        let second = app.clips.join("Game replay 2026-12-26 20-11-00 abcde.mp4");
        fs::write(&second, b"second replay")?;
        app.finish_replay(&second, "Game")?;
        assert!(app.data.lock().jobs.is_empty());
        assert_eq!(count(), 2);
        assert_eq!(events.lock().iter().filter(|t| *t == "notify").count(), 1);
        Ok(())
    }

    #[test]
    fn automatic_replay_rejects_stale_saved_additional_audio() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let core = Core::new(
            dir.path().join("data"),
            dir.path().join("videos"),
            Tools::from_dir(Path::new("")),
            Arc::new(|_, _| {}),
        )?;
        let policy = json!({"enabled":true,"mode":"game","games":[],"sound":true,"mic":false});
        let cfg = Config {
            source: "hwnd:1".into(),
            replay: true,
            game_only: true,
            mic: false,
            extra_audio: vec![device("input", "Aux Mic")],
            ..Config::default()
        };
        for saved in [
            Value::Null,
            json!([{"kind":"input","name":"Changed Mic"}]),
            json!([{"kind":"input"}]),
            json!([{"kind":"input","name":"Aux Mic","unknown":true}]),
        ] {
            core.data.lock().settings["autoReplay"] = policy.clone();
            core.data.lock().settings["capture"]["extraAudio"] = saved;
            let error = core
                .start_auto_replay(cfg.clone(), &policy, || true)
                .unwrap_err();
            assert_eq!(error.to_string(), "Automatic replay settings changed.");
            assert!(core.capture.lock().is_none());
        }
        core.data.lock().settings["capture"]
            .as_object_mut()
            .unwrap()
            .remove("extraAudio");
        let error = core
            .start_auto_replay(cfg, &policy, || true)
            .unwrap_err();
        assert_eq!(error.to_string(), "Automatic replay settings changed.");
        Ok(())
    }

    #[test]
    fn automatic_replay_rejects_stale_saved_microphone_volume() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let core = Core::new(
            dir.path().join("data"),
            dir.path().join("videos"),
            Tools::from_dir(Path::new("")),
            Arc::new(|_, _| {}),
        )?;
        let policy = json!({"enabled":true,"mode":"game","games":[],"sound":true,"mic":false});
        let cfg = Config {
            source: "hwnd:1".into(),
            replay: true,
            game_only: true,
            ..Config::default()
        };
        for (configured, saved) in [
            (100, json!(0)),
            (0, Value::Null),
            (100, json!(201)),
            (100, json!("100")),
            (100, json!(-1)),
        ] {
            let mut cfg = cfg.clone();
            cfg.mic_volume = configured;
            core.data.lock().settings["autoReplay"] = policy.clone();
            core.data.lock().settings["capture"]["micVolume"] = saved;
            let error = core
                .start_auto_replay(cfg, &policy, || true)
                .unwrap_err();
            assert_eq!(error.to_string(), "Automatic replay settings changed.");
            assert!(core.capture.lock().is_none());
        }
        Ok(())
    }

    #[test]
    fn replay_only_stop_rejects_invalid_or_stale_started_without_stopping() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let app = Core::new(
            dir.path().join("data"),
            dir.path().join("videos"),
            Tools::from_dir(Path::new("")),
            Arc::new(|_, _| {}),
        )?;
        app.update_settings(&json!({"notify":false}))?;
        let request = json!({"replayOnly":true,"started":41});
        assert_eq!(app.capture_action("stopCapture", &request)?, Value::Null);
        assert!(app.capture_action("stopCapture", &Value::Null).is_err());
        assert_eq!(app.capture_action("stopCapture", &json!({}))?, Value::Null);
        assert_eq!(
            app.capture_action("stopCapture", &json!({"replayOnly":false}))?,
            Value::Null
        );
        assert_eq!(
            app.capture_action("stopCapture", &json!({"replayOnly":1}))?,
            Value::Null
        );
        assert_eq!(app.capture_action("stopCapture", &json!(true))?, Value::Null);

        let capture_dir = dir.path().join("capture");
        *app.capture.lock() = Some(exited_capture(&capture_dir, true, 41, true)?);
        let ignored = |request: Value| -> Result<()> {
            assert_eq!(app.capture_action("stopCapture", &request)?, Value::Null);
            let lock = app.capture.lock();
            let cap = lock.as_ref().unwrap();
            assert!(cap.config.replay);
            assert_eq!(cap.started, 41);
            assert_eq!(cap.auto_token.as_deref(), Some("automatic"));
            assert!(capture_dir.exists());
            Ok(())
        };
        ignored(json!({}))?;
        ignored(json!(true))?;
        ignored(json!({"replayOnly":false,"started":41}))?;
        ignored(json!({"replayOnly":1,"started":41}))?;
        ignored(json!({"replayOnly":true}))?;
        ignored(json!({"replayOnly":true,"started":null}))?;
        ignored(json!({"replayOnly":true,"started":"41"}))?;
        ignored(json!({"replayOnly":true,"started":41.0}))?;
        ignored(json!({"replayOnly":true,"started":-1}))?;
        ignored(json!({"replayOnly":true,"started":40}))?;
        ignored(json!({"replayOnly":true,"started":42}))?;

        let status = app.capture_action("captureState", &Value::Null)?;
        assert_eq!(status["started"], json!(41));
        assert_eq!(app.auto_replay_token().as_deref(), Some("automatic"));
        let exact = json!({
            "replayOnly":true,
            "started":status["started"].as_u64().unwrap()
        });
        assert_eq!(app.capture_action("stopCapture", &exact)?, Value::Null);
        assert!(app.capture.lock().is_none());
        assert_eq!(app.auto_replay_token(), None);
        assert!(!capture_dir.exists());
        Ok(())
    }

    #[test]
    fn replay_only_stop_spares_full_recording_and_null_stop_is_unchanged() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let app = Core::new(
            dir.path().join("data"),
            dir.path().join("videos"),
            Tools::from_dir(Path::new("")),
            Arc::new(|_, _| {}),
        )?;
        app.update_settings(&json!({"notify":false}))?;
        let recording_dir = dir.path().join("recording");
        *app.capture.lock() = Some(exited_capture(&recording_dir, false, 41, false)?);
        assert_eq!(
            app.capture_action("stopCapture", &json!({"replayOnly":true,"started":41}))?,
            Value::Null
        );
        let lock = app.capture.lock();
        let cap = lock.as_ref().unwrap();
        assert!(!cap.config.replay);
        assert_eq!(cap.started, 41);
        assert!(recording_dir.exists());
        drop(lock);

        let manual_dir = dir.path().join("manual");
        *app.capture.lock() = Some(exited_capture(&manual_dir, true, 42, false)?);
        assert_eq!(
            app.capture_action("stopCapture", &json!({"replayOnly":true,"started":42}))?,
            Value::Null
        );
        assert!(app.capture.lock().is_none());
        assert!(!manual_dir.exists());

        let legacy_dir = dir.path().join("legacy");
        *app.capture.lock() = Some(exited_capture(&legacy_dir, true, 43, false)?);
        assert_eq!(
            app.capture_action("stopCapture", &Value::Null)?,
            Value::Null
        );
        assert!(app.capture.lock().is_none());
        assert!(!legacy_dir.exists());
        Ok(())
    }

    #[test]
    fn automatic_replay_rejects_broader_sources_and_audio() -> Result<()> {
        let mut policy = json!({"enabled":true,"mode":"game","games":[],"sound":true,"mic":false});
        let mut cfg = Config {
            source: "hwnd:1".into(),
            replay: true,
            game_only: true,
            ..Config::default()
        };
        validate_auto_config(&cfg, &policy)?;
        cfg.mic = true;
        assert!(validate_auto_config(&cfg, &policy).is_err());
        cfg.mic = false;
        cfg.game_only = false;
        assert!(validate_auto_config(&cfg, &policy).is_err());
        cfg.system = false;
        policy["sound"] = json!(false);
        validate_auto_config(&cfg, &policy)?;
        cfg.source = "hmonitor:2".into();
        assert!(validate_auto_config(&cfg, &policy).is_err());
        policy["mode"] = json!("desktop");
        validate_auto_config(&cfg, &policy)?;
        policy["enabled"] = json!(false);
        assert!(validate_auto_config(&cfg, &policy).is_err());
        Ok(())
    }

    #[test]
    fn mic_volume_defaults_validates_and_round_trips() -> Result<()> {
        let defaults: Config = serde_json::from_value(json!({}))?;
        assert_eq!(defaults.mic_volume, 100);
        for volume in [0_u16, 100, 200] {
            let cfg: Config = serde_json::from_value(json!({"micVolume": volume}))?;
            assert_eq!(cfg.mic_volume, volume);
            validate_audio_config(&cfg)?;
            let value = serde_json::to_value(&cfg)?;
            assert_eq!(value["micVolume"], json!(volume));
            let roundtrip: Config = serde_json::from_value(value)?;
            assert_eq!(roundtrip.mic_volume, volume);
        }
        let invalid: Config = serde_json::from_value(json!({"micVolume": 201}))?;
        assert!(validate_audio_config(&invalid).is_err());
        Ok(())
    }

    #[test]
    fn config_defaults_and_null_seconds() -> Result<()> {
        let defaults: Config = serde_json::from_value(json!({}))?;
        assert!(defaults.extra_audio.is_empty());
        assert_eq!(defaults.seconds, 30);
        assert_eq!(defaults.buffer_seconds, 0);
        assert!(!defaults.game_only);
        assert_eq!(defaults.mic_device, "");
        assert_eq!(defaults.output_device, "");
        let nulls: Config = serde_json::from_value(json!({
            "seconds": null,
            "bufferSeconds": 120
        }))?;
        assert_eq!(nulls.seconds, 30);
        assert_eq!(nulls.buffer_seconds, 0);
        assert!(!nulls.game_only);
        let game: Config = serde_json::from_value(json!({"gameOnly": true}))?;
        assert!(game.game_only);
        assert_eq!(serde_json::to_value(game)?["gameOnly"], true);
        assert!(serde_json::to_value(Config::default())?.get("bufferSeconds").is_none());
        let mut devices = Config {
            mic_device: "Microphone \"A\" & B".into(),
            output_device: "Speakers & Headphones".into(),
            ..Config::default()
        };
        let value = serde_json::to_value(&devices)?;
        assert_eq!(value["micDevice"], devices.mic_device);
        assert_eq!(value["outputDevice"], devices.output_device);
        let roundtrip: Config = serde_json::from_value(value)?;
        assert_eq!(roundtrip.mic_device, devices.mic_device);
        assert_eq!(roundtrip.output_device, devices.output_device);
        devices.extra_audio = vec![device("input", "Aux Mic"), device("output", "Aux Mix")];
        let value = serde_json::to_value(&devices)?;
        assert_eq!(value["extraAudio"], json!([
            {"kind":"input","name":"Aux Mic"},
            {"kind":"output","name":"Aux Mix"}
        ]));
        let roundtrip: Config = serde_json::from_value(value)?;
        assert_eq!(roundtrip.extra_audio, devices.extra_audio);
        assert!(serde_json::from_value::<AudioDevice>(json!({
            "kind":"input","name":"Aux Mic","unknown":true
        })).is_err());
        Ok(())
    }

    #[test]
    fn full_recordings_reject_default_and_timed_replays() {
        let cfg = Config {
            buffer_seconds: 60,
            ..Config::default()
        };
        for request in [
            Value::Null,
            json!({}),
            json!({"seconds": null}),
            json!({"seconds": 15}),
            json!({"seconds": 30}),
            json!({"seconds": 60, "replay": true}),
        ] {
            let error = replay_request_seconds(&request, &cfg).unwrap_err();
            assert!(error.to_string().contains("bookmark"));
        }
    }

    #[test]
    fn replay_lengths_and_retained_coverage_are_validated() -> Result<()> {
        let mut cfg = Config {
            replay: true,
            buffer_seconds: 60,
            ..Config::default()
        };
        for seconds in [15, 30, 60] {
            assert_eq!(
                replay_request_seconds(&json!({"seconds": seconds}), &cfg)?,
                Some(seconds)
            );
        }
        assert_eq!(replay_request_seconds(&Value::Null, &cfg)?, None);
        assert_eq!(replay_request_seconds(&json!({}), &cfg)?, None);
        assert_eq!(replay_request_seconds(&json!({"seconds": null}), &cfg)?, None);
        for value in [json!({"seconds": 10}), json!({"seconds": 90}), json!(15)] {
            assert!(replay_request_seconds(&value, &cfg).is_err());
        }
        cfg.buffer_seconds = 30;
        assert!(replay_request_seconds(&json!({"seconds": 60}), &cfg).is_err());
        let rows = vec![segment("part00000001.mkv", 20., 22.), segment("part00000002.mkv", 22., 24.)];
        assert!(validate_replay_coverage(&rows, 40., 30, false).is_err());
        assert!(validate_replay_coverage(&rows, 24., 60, true).is_err());
        assert!(validate_replay_coverage(&rows, 30., 15, true).is_err());
        validate_replay_coverage(&rows, 24., 4, false)?;
        validate_replay_coverage(&rows, 24., 4, true)?;
        assert!(validate_replay_coverage(&[], 24., 15, true).is_err());
        let early = [
            segment("part00000000.mkv", 0., 2.),
            segment("part00000001.mkv", 2., 4.),
        ];
        validate_replay_coverage(&early, 3., 30, false)?;
        assert!(validate_replay_coverage(&early, 3., 30, true).is_err());
        let gapped = vec![
            segment("part00000001.mkv", 20., 22.),
            segment("part00000003.mkv", 26., 28.),
        ];
        assert!(validate_replay_coverage(&gapped, 28., 8, true).is_err());
        validate_replay_coverage(&gapped, 28., 2, true)?;
        Ok(())
    }

    #[test]
    fn replay_buffer_uses_enabled_hotkeys_and_prunes_to_budget() -> Result<()> {
        assert_eq!(buffer_budget(10, &json!({})), 10);
        assert_eq!(
            buffer_budget(
                10,
                &json!({"replay15Key": "F1", "replay30Key": "", "replay60Key": "F3"})
            ),
            60
        );
        let capped = buffer_budget(u32::MAX, &json!({"replay60Key": "F3"}));
        assert_eq!(capped, 300);
        assert_eq!(retention_cut(400., capped), 94.);
        let dir = tempfile::tempdir()?;
        let rows = vec![
            segment("part00000000.mkv", 0., 2.),
            segment("part00000001.mkv", 2., 4.),
            segment("part00000002.mkv", 4., 6.),
        ];
        let mut csv = String::new();
        for row in &rows {
            fs::write(dir.path().join(&row.name), b"")?;
            csv.push_str(&format!("{},{},{}\n", row.name, row.start, row.end));
        }
        fs::write(dir.path().join("parts.csv"), csv)?;
        let mut last = -1.;
        prune_rows(dir.path(), &rows, 3., &mut last);
        assert!(!dir.path().join(&rows[0].name).exists());
        assert!(dir.path().join(&rows[1].name).exists());
        assert!(dir.path().join(&rows[2].name).exists());
        assert_eq!(last, 2.);
        assert_eq!(retained_parts(dir.path()).len(), 2);
        Ok(())
    }

    #[test]
    fn game_only_rejects_monitor_and_missing_system_audio() {
        let monitor = Config {
            source: "hmonitor:1".into(),
            game_only: true,
            ..Config::default()
        };
        assert!(validate_game_only(&monitor).is_err());
        let silent = Config {
            source: "hwnd:1".into(),
            game_only: true,
            system: false,
            ..Config::default()
        };
        assert!(validate_game_only(&silent).is_err());
        assert!(validate_game_only(&Config {
            source: "hwnd:1".into(),
            game_only: true,
            ..Config::default()
        })
        .is_ok());
    }

    #[test]
    fn bookmark_rules_and_persistence() -> Result<()> {
        assert!(validate_bookmark_config(&Config::default()).is_ok());
        assert!(validate_bookmark_config(&Config {
            replay: true,
            ..Config::default()
        })
        .is_err());
        let mut bookmarks = Vec::new();
        assert!(add_bookmark(&mut bookmarks, 1.)?);
        assert!(!add_bookmark(&mut bookmarks, 1.25)?);
        assert!(add_bookmark(&mut bookmarks, 1.5)?);
        assert!(add_bookmark(&mut bookmarks, 1.).is_err());
        assert!(add_bookmark(&mut bookmarks, f64::NAN).is_err());
        assert!(add_bookmark(&mut bookmarks, -1.).is_err());
        bookmarks = (0..MAX_BOOKMARKS).map(|n| n as f64).collect();
        assert!(!add_bookmark(&mut bookmarks, 1000.)?);
        let dir = tempfile::tempdir()?;
        write_bookmarks(dir.path(), &[1., 1.5])?;
        write_bookmarks(dir.path(), &[1., 1.5, 3.])?;
        assert_eq!(read_bookmarks(dir.path()), vec![1., 1.5, 3.]);
        fs::write(dir.path().join("output"), "../outside.mp4")?;
        assert!(read_output_name(dir.path()).is_none());
        assert_eq!(
            sanitize_bookmarks([3., 1., 1.25, -1., f64::NAN, 11.], 10.),
            vec![1., 3.]
        );
        Ok(())
    }

    #[test]
    fn metadata_labels_cover_game_system_microphone_and_additional_devices() -> Result<()> {
        assert_eq!(
            audio_labels(&Config {
                game_only: true,
                mic: true,
                ..Config::default()
            }),
            vec!["Game audio", "Microphone"]
        );
        assert_eq!(
            audio_labels(&Config {
                mic: true,
                ..Config::default()
            }),
            vec!["System audio", "Microphone"]
        );
        assert_eq!(
            audio_labels(&Config {
                output_device: "Speakers".into(),
                mic: true,
                mic_device: "Desk Mic".into(),
                extra_audio: vec![device("output", "Aux Mix")],
                ..Config::default()
            }),
            vec!["Speakers", "Desk Mic", "Aux Mix"]
        );
        let mut cmd = Command::new("metadata-test");
        audio_metadata(&mut cmd, 0, "Game audio");
        let args = cmd
            .get_args()
            .map(|arg| arg.to_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(
            args,
            [
                "-metadata:s:a:0",
                "title=Game audio",
                "-metadata:s:a:0",
                "handler_name=Game audio"
            ]
        );
        Ok(())
    }

    #[test]
    fn segment_times_must_be_finite_and_increasing() -> Result<()> {
        let dir = tempfile::tempdir()?;
        fs::write(
            dir.path().join("parts.csv"),
            concat!(
                "part00000000.mkv,-1,0\n",
                "part00000001.mkv,0,inf\n",
                "part00000002.mkv,2,2\n",
                "part00000003.mkv,4,3\n",
                "part00000004.mkv,8.021,10.021\n",
                "part00000005.mkv,10.021,",
            ),
        )?;
        let rows = parts(dir.path());
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].name, "part00000004.mkv");
        Ok(())
    }

    #[test]
    fn capture_segment_and_replay() -> Result<()> {
        let dir = tempfile::Builder::new().prefix("clips #1 ").tempdir()?;
        let tools = Tools::from_dir(Path::new(""));
        let c = Config {
            height: 360,
            fps: 30,
            mbps: 2,
            system: false,
            mic: false,
            ..Config::default()
        };
        let mut cmd = encode_command(
            &tools,
            dir.path(),
            &c,
            "testsrc2=size=480x270:rate=30:duration=14,format=yuv420p[v]",
            "libx264",
        );
        let o = cmd.output()?;
        ensure!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        let rows = parts(dir.path());
        assert_eq!(rows.len(), 7);
        let out = dir.path().join("Replay.mp4");
        assemble(&tools, dir.path(), &rows[3..], &out, Some(7.5))?;
        let meta = tools.probe(&out, &Cancel::default())?;
        assert!(
            (meta.duration - 7.5).abs() < 0.15,
            "duration {}",
            meta.duration
        );
        let shifted = dir.path().join("Shifted replay.mp4");
        let duration = assemble_with_config(
            &tools,
            dir.path(),
            &rows[3..],
            &shifted,
            1.292,
            Some(6.5),
            Some(&c),
        )?;
        assert!((duration - 6.5).abs() < 0.06, "duration {duration}");
        Ok(())
    }
    #[test]
    fn only_a_failed_memory_start_retries_with_disk() -> Result<()> {
        let mut calls = vec![];
        let disk = start_buffer(Some(1234), |budget| {
            calls.push(budget);
            if budget.is_some() {
                return Err(EncoderStartup("No pipe".into()).into());
            }
            Ok("disk")
        })?;
        assert_eq!(calls, [Some(1234), None]);
        assert_eq!(disk, "disk");
        let denied: Result<()> = start_buffer(Some(1234), |budget| {
            assert!(budget.is_some());
            bail!("The source changed.")
        });
        assert!(denied.is_err());
        Ok(())
    }

    #[test]
    fn memory_replay_preserves_both_tracks_and_frames_at_late_shortcuts() -> Result<()> {
        let d = tempfile::tempdir()?;
        let tools = Tools::from_dir(Path::new(""));
        let c = Config {
            fps: 24,
            mbps: 1,
            system: true,
            mic: true,
            game_only: true,
            replay: true,
            seconds: 15,
            buffer_seconds: 60,
            ..Config::default()
        };
        // Feed silence directly into the encoder. This exercises the real pipe
        // and AAC tracks without opening a microphone or recording the desktop.
        let mut child = capture_command(
            &tools,
            d.path(),
            &c,
            "color=c=navy:s=96x64:r=24:d=70,format=yuv420p[v]",
            "libx264",
            VideoPath::Cpu,
            true,
        )
        .spawn()?;
        let mut pcm = child.stdin.take().unwrap();
        let writer = thread::spawn(move || {
            for _ in 0..6850 {
                pcm.write_all(&[0; 3840])?;
            }
            std::io::Result::Ok(())
        });
        let result = child.wait_with_output()?;
        ensure!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        writer.join().unwrap()?;
        assert_eq!(fs::read_dir(d.path())?.count(), 0);
        let b = Buffer::from_fixture(&result.stdout, c.buffer_seconds)?;
        for seconds in [15, 30, 60] {
            let snap = b.snapshot(seconds, c.fps, true)?;
            assert!(snap.start_ms > 8000);
            let out = d.path().join(format!("{seconds}.mp4"));
            save_snapshot(&tools, &out, &snap, &audio_labels(&c))?;
            let info = tools.probe(&out, &Cancel::default())?;
            assert_eq!(info.audio.len(), 2);
            assert_eq!(info.audio[0].label, "Game audio");
            assert_eq!(info.audio[1].label, "Microphone");
            assert!(info.audio.iter().all(|t| t.channels == 2));
            assert!((info.duration - f64::from(seconds)).abs() < 0.08);
            let mut probe = command(&tools.probe);
            probe
                .args([
                    "-v",
                    "error",
                    "-select_streams",
                    "v:0",
                    "-count_frames",
                    "-show_entries",
                    "stream=nb_read_frames",
                    "-of",
                    "csv=p=0",
                ])
                .arg(&out);
            let count = run(probe, 20, &Cancel::default(), |_| {})?;
            assert_eq!(
                std::str::from_utf8(&count)?.trim().parse::<u32>()?,
                seconds * c.fps
            );
        }
        Ok(())
    }

    #[test]
    fn live_memory_replay_never_creates_segments_and_keeps_capturing() -> Result<()> {
        let d = tempfile::tempdir()?;
        let tools = Tools::from_dir(Path::new(""));
        let c = Config {
            height: 360,
            fps: 24,
            mbps: 2,
            system: false,
            mic: false,
            replay: true,
            seconds: 2,
            encoder: "libx264".into(),
            ..Config::default()
        };
        let mut rec = Capture::start(
            &tools,
            d.path(),
            c,
            Some("testsrc2=size=320x180:rate=24:duration=30,realtime,format=yuv420p[v]"),
        )?;
        assert_eq!(rec.status()["buffer"], "memory");
        let buffer = rec.buffer.as_ref().unwrap();
        let start = Instant::now();
        while buffer.snapshot(2, 24, true).is_err() {
            ensure!(
                start.elapsed() < Duration::from_secs(8),
                "No frames in memory"
            );
            thread::sleep(Duration::from_millis(50));
        }
        let pinned = buffer.snapshot(2, 24, true)?;
        assert!(!rec.dir.exists());
        assert_eq!(fs::read_dir(d.path())?.count(), 0);
        let saved = rec.replay(&tools, d.path())?;
        let meta = tools.probe(&saved, &Cancel::default())?;
        assert!(
            (meta.duration - 2.0).abs() < 0.06,
            "duration {}",
            meta.duration
        );
        assert!(rec.child.try_wait()?.is_none());
        assert!(rec.close(&tools, d.path(), false)?.is_none());
        let again = d.path().join("Saved after stop.mp4");
        save_snapshot(&tools, &again, &pinned, &[])?;
        assert_eq!(fs::read_dir(d.path())?.count(), 2);
        Ok(())
    }
    #[test]
    fn live_replay_uses_the_open_segment_and_continues() -> Result<()> {
        let d = tempfile::tempdir()?;
        let tools = Tools::from_dir(Path::new(""));
        let c = Config {
            height: 360,
            fps: 24,
            mbps: 2,
            system: false,
            mic: false,
            replay: true,
            seconds: 10,
            encoder: "libx264".into(),
            ..Config::default()
        };
        let mut rec = Capture::start_attempt(
            &tools,
            d.path(),
            Config {
                buffer_seconds: c.seconds,
                ..c
            },
            Some("testsrc2=size=320x180:rate=24:duration=30,realtime,format=yuv420p[v]"),
            "libx264",
            VideoPath::Cpu,
            None,
            &|| Ok(()),
        )?;
        assert!(rec.buffer.is_none());
        let temp = rec.dir.clone();
        let clock = Instant::now();
        while parts(&temp).is_empty() {
            ensure!(clock.elapsed() < Duration::from_secs(8), "No live segments");
            thread::sleep(Duration::from_millis(100));
        }
        let saved = rec.replay(&tools, d.path())?;
        let info = tools.probe(&saved, &Cancel::default())?;
        assert!(
            info.duration >= 2.0 && info.duration <= 6.0,
            "duration {}",
            info.duration
        );
        assert!(rec.child.try_wait()?.is_none());
        assert!(rec.close(&tools, d.path(), false)?.is_none());
        assert!(!temp.exists());
        assert!(saved.is_file());
        Ok(())
    }
    #[test]
    fn recovers_only_recording_segments() -> Result<()> {
        let d = tempfile::tempdir()?;
        let tools = Tools::from_dir(Path::new(""));
        let app = Core::new(
            d.path().join("app"),
            d.path().join("videos"),
            tools.clone(),
            Arc::new(|_, _| {}),
        )?;
        let dir = app.cache.join(format!("capture-{}", uid()));
        fs::create_dir(&dir)?;
        let cfg = Config {
            height: 360,
            fps: 24,
            system: false,
            mic: false,
            mbps: 2,
            ..Config::default()
        };
        let mut c = encode_command(
            &tools,
            &dir,
            &cfg,
            "testsrc2=size=320x180:rate=24:duration=6,format=yuv420p[v]",
            "libx264",
        );
        ensure!(c.output()?.status.success(), "No test capture");
        fs::write(dir.join("mode"), "record")?;
        app.recover_capture(&dir)?;
        assert!(!dir.exists());
        let clips = app.data.lock().library.clone();
        assert_eq!(clips.len(), 1);
        assert!((tools.probe(&clips[0].file, &Cancel::default())?.duration - 6.).abs() < 0.1);
        fs::create_dir(&dir)?;
        fs::write(dir.join("mode"), "replay")?;
        app.recover_capture(&dir)?;
        assert!(!dir.exists());
        assert_eq!(app.data.lock().library.len(), 1);
        Ok(())
    }
    fn write_synthetic_audio(pipe: &mut impl Write, tracks: usize, millis: usize) -> Result<()> {
        let mut data = Vec::with_capacity(48 * millis * tracks * 4);
        for frame in 0..48 * millis {
            let time = frame as f64 / 48000.0;
            for track in 0..tracks {
                let sample = ((time * (440.0 + 110.0 * track as f64)
                    * std::f64::consts::TAU)
                    .sin()
                    * 6000.0) as i16;
                for _ in 0..2 {
                    data.extend_from_slice(&sample.to_le_bytes());
                }
            }
        }
        pipe.write_all(&data)?;
        Ok(())
    }

    fn audio_segments(
        tools: &Tools,
        dir: &Path,
        c: &Config,
        millis: usize,
    ) -> Result<Vec<Segment>> {
        let filter = format!(
            "testsrc2=size=320x180:rate={}:duration={},format=yuv420p[v]",
            c.fps,
            millis / 1000 + 1
        );
        let mut child = encode_command(tools, dir, c, &filter, "libx264").spawn()?;
        let mut pipe = child.stdin.take().unwrap();
        // The live pipe supplies interleaved 48 kHz stereo i16 pairs.
        let sources = audio_labels(c).len();
        let data = vec![0u8; 48 * millis * sources * 2 * 2];
        let sent = pipe.write_all(&data);
        drop(pipe);
        let o = child.wait_with_output()?;
        ensure!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        sent?;
        Ok(parts(dir))
    }

    fn synthetic_segments(
        tools: &Tools,
        dir: &Path,
        cfg: &Config,
        millis: usize,
    ) -> Result<Vec<Segment>> {
        let filter = format!(
            "testsrc2=size=320x180:rate={}:duration={},format=yuv420p[v]",
            cfg.fps,
            millis / 1000 + 1
        );
        let mut child = encode_command(tools, dir, cfg, &filter, "libx264").spawn()?;
        let mut pipe = child.stdin.take().unwrap();
        let sent = write_synthetic_audio(&mut pipe, audio_labels(cfg).len(), millis);
        drop(pipe);
        let output = child.wait_with_output()?;
        ensure!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        sent?;
        Ok(parts(dir))
    }

    fn assert_synthetic_tracks(
        tools: &Tools,
        file: &Path,
        cfg: &Config,
        seconds: f64,
    ) -> Result<()> {
        let info = tools.probe(file, &Cancel::default())?;
        let labels = audio_labels(cfg);
        assert_eq!(info.audio.len(), labels.len());
        assert_eq!(
            info.audio
                .iter()
                .map(|track| track.label.as_str())
                .collect::<Vec<_>>(),
            labels.iter().map(String::as_str).collect::<Vec<_>>()
        );
        assert!(info
            .audio
            .iter()
            .all(|track| track.codec == "aac" && track.channels == 2));
        assert!(
            (info.duration - seconds).abs() < 0.15,
            "duration {}",
            info.duration
        );

        let mut frames = command(&tools.probe);
        frames
            .args([
                "-v",
                "error",
                "-select_streams",
                "v:0",
                "-count_frames",
                "-show_entries",
                "stream=nb_read_frames",
                "-of",
                "csv=p=0",
            ])
            .arg(file);
        let count = run(frames, 20, &Cancel::default(), |_| {})?;
        let count = std::str::from_utf8(&count)?.trim().parse::<u32>()?;
        assert_eq!(count, (seconds * f64::from(cfg.fps)).round() as u32);

        for (track, _) in labels.iter().enumerate() {
            let mut decode = tools.ffmpeg();
            decode
                .args([
                    "-i",
                    file.to_str().unwrap(),
                    "-map",
                    &format!("0:a:{track}"),
                    "-t",
                    "1",
                    "-f",
                    "s16le",
                    "-acodec",
                    "pcm_s16le",
                    "-ac",
                    "2",
                    "-ar",
                    "48000",
                    "pipe:1",
                ]);
            let pcm = run(decode, 20, &Cancel::default(), |_| {})?;
            let samples = pcm
                .chunks_exact(4)
                .map(|frame| {
                    let left = i16::from_le_bytes([frame[0], frame[1]]) as f64;
                    let right = i16::from_le_bytes([frame[2], frame[3]]) as f64;
                    assert!((left - right).abs() < 2.0);
                    (left + right) / 2.0
                })
                .collect::<Vec<_>>();
            let power = |frequency: f64| {
                let mut real = 0.0;
                let mut imaginary = 0.0;
                for (index, sample) in samples.iter().enumerate() {
                    let phase = std::f64::consts::TAU * frequency * index as f64 / 48000.0;
                    real += sample * phase.cos();
                    imaginary -= sample * phase.sin();
                }
                (real * real + imaginary * imaginary) / samples.len().pow(2) as f64
            };
            let expected = power(440.0 + 110.0 * track as f64);
            assert!(expected > 1_000_000.0, "track {track}: {expected}");
            for other in 0..labels.len() {
                if other != track {
                    let crosstalk = power(440.0 + 110.0 * other as f64);
                    assert!(
                        crosstalk < expected / 1000.0,
                        "track {track}, other {other}: {crosstalk} vs {expected}"
                    );
                }
            }
        }
        Ok(())
    }

    #[test]
    fn synthetic_three_and_eight_track_disk_and_memory_replays() -> Result<()> {
        let tools = Tools::from_dir(Path::new(""));
        for tracks in [3, 8] {
            let dir = tempfile::tempdir()?;
            let primaries = if tracks == 8 { 2 } else { 0 };
            let extras = (0..tracks - primaries)
                .map(|index| {
                    device(
                        if index % 2 == 0 { "input" } else { "output" },
                        &format!("Aux {index}"),
                    )
                })
                .collect::<Vec<_>>();
            let cfg = Config {
                fps: 24,
                mbps: 1,
                system: primaries == 2,
                mic: primaries == 2,
                replay: true,
                seconds: 2,
                buffer_seconds: 15,
                extra_audio: extras,
                ..Config::default()
            };
            validate_audio_config(&cfg)?;
            let rows = synthetic_segments(&tools, dir.path(), &cfg, 4500)?;
            let disk = dir.path().join(format!("Disk {tracks}.mp4"));
            assemble_with_config(
                &tools,
                dir.path(),
                &rows,
                &disk,
                0.0,
                Some(4.0),
                Some(&cfg),
            )?;
            assert_synthetic_tracks(&tools, &disk, &cfg, 4.0)?;

            let memory_dir = tempfile::tempdir()?;
            let mut child = capture_command(
                &tools,
                memory_dir.path(),
                &cfg,
                "color=c=navy:s=96x64:r=24:d=6,format=yuv420p[v]",
                "libx264",
                VideoPath::Cpu,
                true,
            )
            .spawn()?;
            let mut pipe = child.stdin.take().unwrap();
            let writer = thread::spawn(move || write_synthetic_audio(&mut pipe, tracks, 6000));
            let result = child.wait_with_output()?;
            ensure!(
                result.status.success(),
                "{}",
                String::from_utf8_lossy(&result.stderr)
            );
            writer.join().unwrap()?;
            let buffer = Buffer::from_fixture(&result.stdout, cfg.buffer_seconds)?;
            let snapshot = buffer.snapshot(2, cfg.fps, false)?;
            let memory = memory_dir.path().join(format!("Memory {tracks}.mp4"));
            save_snapshot(&tools, &memory, &snapshot, &audio_labels(&cfg))?;
            assert_synthetic_tracks(&tools, &memory, &cfg, 2.0)?;
        }
        Ok(())
    }

    #[test]
    fn single_audio_source_keeps_its_label() -> Result<()> {
        let tools = Tools::from_dir(Path::new(""));
        for (mic, label) in [(true, "Microphone"), (false, "System audio")] {
            let dir = tempfile::tempdir()?;
            let c = Config {
                fps: 30,
                mbps: 2,
                system: !mic,
                mic,
                ..Config::default()
            };
            let rows = audio_segments(&tools, dir.path(), &c, 3500)?;
            let out = dir.path().join("Single.mp4");
            assemble(&tools, dir.path(), &rows, &out, None)?;
            let info = tools.probe(&out, &Cancel::default())?;
            assert_eq!(info.audio.len(), 1);
            assert_eq!(info.audio[0].label, label);
            assert!((info.duration - 3.5).abs() < 0.06);
        }
        Ok(())
    }

    #[test]
    fn two_track_recording_and_replay_keep_segment_timing() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let tools = Tools::from_dir(Path::new(""));
        let c = Config {
            fps: 24,
            mbps: 2,
            system: true,
            mic: true,
            ..Config::default()
        };
        let rows = audio_segments(&tools, dir.path(), &c, 23500)?;
        assert_eq!(rows.len(), 12);
        for (name, selected, limit, seconds) in [
            ("Full.mp4", &rows[..], None, 23.5),
            ("Replay.mp4", &rows[3..], Some(15.25), 15.25),
        ] {
            let out = dir.path().join(name);
            assemble(&tools, dir.path(), selected, &out, limit)?;
            let info = tools.probe(&out, &Cancel::default())?;
            assert!(
                (info.duration - seconds).abs() < 0.06,
                "{name}: {} s",
                info.duration
            );
            assert_eq!(info.audio.len(), 2);
            assert_eq!(info.audio[0].label, "System audio");
            assert_eq!(info.audio[1].label, "Microphone");
            assert!(info.audio.iter().all(|track| track.channels == 2));

            // A replay's time limit can mask gaps by cutting frames off the end.
            let mut probe = command(&tools.probe);
            probe
                .args([
                    "-v",
                    "error",
                    "-select_streams",
                    "v:0",
                    "-show_entries",
                    "packet=pts_time",
                    "-of",
                    "csv=p=0",
                ])
                .arg(&out);
            let pts = run(probe, 20, &Cancel::default(), |_| {})?;
            let times = std::str::from_utf8(&pts)?
                .lines()
                .map(|s| s.trim().parse::<f64>())
                .collect::<Result<Vec<_>, _>>()?;
            assert_eq!(
                times.len(),
                (seconds * c.fps as f64).round() as usize,
                "{name}"
            );
            for pair in times.windows(2) {
                let delta = pair[1] - pair[0];
                assert!(
                    (delta - 1.0 / c.fps as f64).abs() < 0.002,
                    "{name}: {pair:?}"
                );
            }
        }
        Ok(())
    }
}
