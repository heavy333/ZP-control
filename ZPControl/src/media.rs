use anyhow::{anyhow, bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    fs,
    io::{BufRead, BufReader, Read},
    path::{Path, PathBuf},
    process::{ChildStdin, Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, OnceLock,
    },
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;
#[path = "sequence_render.rs"]
mod sequence_render;
pub use sequence_render::SequencePart;
pub const MIB: u64 = 1024 * 1024;
// Only local, self-contained media. Block manifests and network-backed inputs.
const FORMATS:&str="mov,mp4,m4a,3gp,3g2,mj2,matroska,webm,avi,asf,flv,ogg,mpeg,mpegts,mpegvideo,m4v,h264,hevc,av1,ivf,mxf,nut,dv,rm,gif,apng,webp_pipe,png_pipe,jpeg_pipe,bmp_pipe,tiff_pipe,avif,ico,image2,jpegxl_pipe";
pub type Cancel = Arc<AtomicBool>;
pub fn cancelled(cancel: &Cancel) -> Result<()> {
    ensure!(!cancel.load(Ordering::Relaxed), "Canceled");
    Ok(())
}
pub fn command(tool: impl AsRef<std::ffi::OsStr>) -> Command {
    #[allow(unused_mut)]
    let mut cmd = Command::new(tool);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    cmd
}
pub fn unique_file(path: &Path) -> Result<fs::File> {
    fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(path)
        .with_context(|| format!("Cannot create {}", path.display()))
}
pub fn copy_unique(from: &Path, to: &Path) -> Result<()> {
    let mut src = fs::File::open(from)?;
    let mut dst = unique_file(to)?;
    if let Err(e) = std::io::copy(&mut src, &mut dst).and_then(|_| dst.sync_all()) {
        drop(dst);
        let _ = fs::remove_file(to);
        return Err(e.into());
    }
    Ok(())
}
pub struct Temp(pub PathBuf);
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}
pub fn run(
    cmd: Command,
    timeout: u64,
    cancel: &Cancel,
    progress: impl Fn(f64) + Send + Sync,
) -> Result<Vec<u8>> {
    run_with_input(cmd, timeout, cancel, progress, None)
}

pub fn run_with_input(
    cmd: Command,
    timeout: u64,
    cancel: &Cancel,
    progress: impl Fn(f64) + Send + Sync,
    input: Option<&(dyn Fn(&mut ChildStdin) -> std::io::Result<()> + Sync)>,
) -> Result<Vec<u8>> {
    run_piped(cmd, timeout, cancel, progress, input, None)
}

fn run_piped(
    mut cmd: Command,
    timeout: u64,
    cancel: &Cancel,
    progress: impl Fn(f64) + Send + Sync,
    input: Option<&(dyn Fn(&mut ChildStdin) -> std::io::Result<()> + Sync)>,
    binary_bytes: Option<usize>,
) -> Result<Vec<u8>> {
    cancelled(cancel)?;
    let mut child = cmd
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("Could not start the media tool. Keep the media folder beside ZP control.exe.")?;
    #[cfg(windows)]
    let _job = crate::windows::guard_process(&mut child)?;
    let start = Instant::now();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let stderr = child.stderr.take().unwrap();
    let (status, out, err, written) = thread::scope(|s| -> Result<_> {
        // Keep timeout and cancellation live if the muxer stops consuming input.
        let writer = input.map(|feed| {
            let mut pipe = child.stdin.take().unwrap();
            s.spawn(move || feed(&mut pipe))
        });
        let logs = s.spawn(move || {
            let mut data = Vec::new();
            let _ = stderr.take(131072).read_to_end(&mut data);
            data
        });
        let reader = s.spawn(move || {
            // PCM can contain arbitrary newlines and has a known, hard size limit.
            if let Some(size) = binary_bytes {
                let mut out = Vec::with_capacity(size + 1);
                if stdout.take(size as u64 + 1).read_to_end(&mut out).is_err() {
                    out.clear();
                }
                return out;
            }
            let mut out = Vec::new();
            let mut line = Vec::new();
            while let Ok(n) = stdout.read_until(b'\n', &mut line) {
                if n == 0 {
                    break;
                }
                if let Some(t) = line.strip_prefix(b"out_time_us=") {
                    if let Ok(us) = String::from_utf8_lossy(t).trim().parse::<f64>() {
                        progress(us / 1e6)
                    }
                }
                if out.len() < 2_000_000 {
                    out.extend(&line)
                }
                line.clear();
            }
            out
        });
        let status = loop {
            if let Some(st) = child.try_wait()? {
                break st;
            }
            if cancel.load(Ordering::Relaxed) || start.elapsed().as_secs() > timeout {
                let _ = child.kill();
                let _ = child.wait();
                cancelled(cancel)?;
                bail!("Media operation timed out")
            }
            thread::sleep(Duration::from_millis(45));
        };
        Ok((
            status,
            reader.join().unwrap_or_default(),
            logs.join().unwrap_or_default(),
            writer.map(|w| {
                w.join()
                    .unwrap_or_else(|_| Err(std::io::Error::other("Replay writer stopped.")))
            }),
        ))
    })?;
    if !status.success() {
        let text = String::from_utf8_lossy(&err);
        bail!(
            "Media tool failed. {}",
            text.trim().chars().take(420).collect::<String>()
        )
    }
    if let Some(result) = written {
        result.context("Couldn't finish writing the replay.")?;
    }
    Ok(out)
}
#[derive(Clone, Debug)]
pub struct Tools {
    pub ff: PathBuf,
    pub probe: PathBuf,
    encoders: Arc<OnceLock<Vec<String>>>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Audio {
    pub index: u64,
    pub label: String,
    pub codec: String,
    pub channels: u64,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Info {
    pub width: u32,
    pub height: u32,
    pub duration: f64,
    pub size: u64,
    pub video: String,
    pub vindex: u64,
    pub mp4: bool,
    pub fps: f64,
    pub audio: Vec<Audio>,
    pub video_bps: u64,
}
#[derive(Debug, Default, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Options {
    #[serde(default = "original_preset")]
    pub preset: String,
    pub encoder: String,
    pub start: f64,
    pub end: Option<f64>,
    pub audio: Option<Vec<u64>>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub volumes: BTreeMap<String, u8>,
    pub size: Option<f64>,
    pub height: Option<u32>,
    pub fps: Option<f64>,
    pub kbps: Option<u32>,
    pub local: bool,
    pub export_only: bool,
    pub force: bool,
}
fn original_preset() -> String {
    "original".into()
}
impl Options {
    fn volume(&self, stream: u64) -> u8 {
        self.volumes.get(&stream.to_string()).copied().unwrap_or(100)
    }
}

// Keep each fader independent of the number of open devices. Sum in float,
// then catch overlapping peaks near -1 dBFS without boosting quieter audio.
// Compensate for the limiter's lookahead so the mix stays in sync with video.
fn stereo_mix(tracks: impl ExactSizeIterator<Item = (u64, u8)>) -> String {
    let count = tracks.len();
    let mut filter = String::new();
    for (j, (id, level)) in tracks.enumerate() {
        filter.push_str(&format!(
            "[0:{id}]aresample=48000:async=1:first_pts=0,aformat=sample_fmts=fltp:channel_layouts=stereo"
        ));
        if level != 100 {
            filter.push_str(&format!(",volume={level}/100"));
        }
        filter.push_str(&format!("[a{j}];"));
    }
    for j in 0..count {
        filter.push_str(&format!("[a{j}]"));
    }
    filter.push_str(&format!(
        "amix=inputs={count}:duration=longest:normalize=0,\
         alimiter=limit=0.891:attack=5:release=50:level=0:latency=1[mix]"
    ));
    filter
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Plan {
    pub start: f64,
    pub length: f64,
    pub tracks: Vec<u64>,
    pub copy: bool,
    pub keep_video: bool,
    pub keep_audio: bool,
    pub audio_kbps: u32,
    pub w: u32,
    pub h: u32,
    pub fps: f64,
    pub target: f64,
    pub kbps: u32,
    pub estimate: u64,
}
#[derive(Debug, Serialize)]
pub struct Output {
    pub encoder: String,
    pub bytes: u64,
}
impl Info {
    pub fn plan(&self, o: &Options) -> Result<Plan> {
        ensure!(
            self.duration > 0.0 && self.width > 0 && self.height > 0,
            "No readable video duration or dimensions."
        );
        let start = o.start.clamp(0., self.duration);
        let end = o.end.unwrap_or(self.duration).clamp(0., self.duration);
        let length = end - start;
        ensure!(length + 1e-9 >= 0.05, "Choose a longer time range.");
        let mut tracks: Vec<_> = self
            .audio
            .iter()
            .filter(|a| o.audio.as_ref().is_none_or(|ids| ids.contains(&a.index)))
            .map(|a| a.index)
            .collect();
        if let Some(ids) = &o.audio {
            ensure!(
                ids.len() == tracks.len(),
                "The audio tracks changed. Reopen this clip."
            )
        }
        ensure!(
            o.volumes.values().all(|&level| level <= 100)
                && o.volumes.len()
                    == tracks
                        .iter()
                        .filter(|id| o.volumes.contains_key(&id.to_string()))
                        .count(),
            "Choose a volume from 0 to 100 for each selected audio track."
        );
        tracks.retain(|&id| o.volume(id) > 0);
        let unity = tracks.iter().all(|&id| o.volume(id) == 100);
        let (size, mut height, fps) = match o.preset.as_str() {
            "original" => (
                if o.export_only { 0. } else { 95. },
                self.width.min(self.height),
                self.fps,
            ),
            "high" => (0., 1440, 60.),
            "balanced" | "discord" => (95., 1080, 60.),
            "compact" => (50., 720, 60.),
            "custom" => (
                o.size.unwrap_or(95.).clamp(1., 16384.),
                o.height.unwrap_or(1080).clamp(144, 4320),
                o.fps.unwrap_or(60.).clamp(10., 144.),
            ),
            _ => bail!("Choose a compression preset."),
        };
        let fps = fps.min(self.fps);
        let audio_rate = if tracks.is_empty() {
            0
        } else if o.preset == "original" {
            256
        } else {
            160
        };
        let available =
            ((size * MIB as f64 * 8. * 0.965 / length / 1000.) as u32).saturating_sub(audio_rate);
        if o.preset == "discord" {
            height = match available {
                5200.. => 1080,
                2350.. => 720,
                1050.. => 480,
                _ => 360,
            }
        }
        let scale = (height as f64 / self.width.min(self.height) as f64).min(1.0);
        let even = |x: u32| 2 * ((x as f64 * scale / 2.).floor() as u32).max(1);
        let (w, h) = (even(self.width), even(self.height));
        let cap = match o.preset.as_str() {
            "custom" => o.kbps.unwrap_or(15000).clamp(100, 150000),
            // Estimate only. Source-quality cuts use constant quality, without a rate cap.
            "original" => ((self.size as f64 * 8. / self.duration / 1000.) as u32).max(1000),
            _ => {
                (w as f64 * h as f64 * fps.min(90.) * if o.preset == "high" { 0.17 } else { 0.128 }
                    / 1000.)
                    .round()
                    .max(1000.) as u32
            }
        };
        let kbps = if size > 0. && o.preset != "original" { cap.min(available) } else { cap };
        let fits = size == 0. || self.size as f64 <= size * MIB as f64;
        let trimmed = start > 0.001 || end < self.duration - 0.001;
        let keep_video = self.video == "h264"
            && !trimmed
            && fits
            && self.width == w
            && self.height == h
            && fps >= self.fps - 0.02
            && (o.preset != "custom" || self.size as f64 * 8. / length / 1000. <= cap as f64)
            && !o.force;
        let copy = !trimmed
            && fits
            && tracks.len() == self.audio.len()
            && unity
            && !o.force
            && (o.preset == "original"
                || (keep_video
                    && self.mp4
                    && self.audio.len() <= 1
                    && self.audio.iter().all(|a| a.codec == "aac")));
        let keep_audio = o.preset == "original"
            && fits
            && !trimmed
            && !o.force
            && unity
            && tracks.len() == 1
            && self
                .audio
                .iter()
                .any(|a| a.index == tracks[0] && a.codec == "aac");
        ensure!(
            copy || kbps >= 180,
            "Target too small. Shorten this clip or choose a larger size."
        );
        let estimate = if copy {
            self.size
        } else if keep_video {
            let video_bytes = if self.video_bps > 0 {
                self.video_bps as f64 * length / 8.
            } else {
                (self.size as f64 - length * 160000. * self.audio.len() as f64 / 8.)
                    .max(self.size as f64 * 0.65)
            };
            ((video_bytes + audio_rate as f64 * 1000. * length / 8.) * 1.012) as u64
        } else {
            ((kbps as f64 + audio_rate as f64) * 1000. * length / 8. * 1.012) as u64
        };
        Ok(Plan {
            start,
            length,
            tracks,
            copy,
            keep_video,
            keep_audio,
            audio_kbps: audio_rate,
            w,
            h,
            fps,
            target: size,
            kbps,
            estimate,
        })
    }
}
fn num(v: &Value) -> f64 {
    v.as_f64()
        .or_else(|| v.as_str()?.parse().ok())
        .filter(|n| n.is_finite())
        .unwrap_or_default()
}
fn ratio(value: &Value) -> Option<f64> {
    let (n, d) = value.as_str()?.split_once('/')?;
    let x = n.parse::<f64>().ok()? / d.parse::<f64>().ok()?;
    (x > 0. && x <= 1000.).then_some(x)
}
impl Tools {
    pub fn from_dir(dir: &Path) -> Self {
        let binary = |s: &str| {
            dir.join(if cfg!(windows) {
                format!("{s}.exe")
            } else {
                s.to_owned()
            })
        };
        Self {
            ff: binary("ffmpeg"),
            probe: binary("ffprobe"),
            encoders: Default::default(),
        }
    }
    pub fn ffmpeg(&self) -> Command {
        let mut c = command(&self.ff);
        c.args(["-hide_banner", "-loglevel", "error", "-nostdin"]);
        c
    }
    pub fn probe(&self, file: &Path, cancel: &Cancel) -> Result<Info> {
        let mut c = command(&self.probe);
        c.args([
            "-v",
            "error",
            "-protocol_whitelist",
            "file",
            "-format_whitelist",
            FORMATS,
            "-show_streams",
            "-show_format",
            "-of",
            "json",
            "-i",
        ])
        .arg(file);
        let value: Value = serde_json::from_slice(&run(c, 45, cancel, |_| {})?)?;
        let streams = value["streams"]
            .as_array()
            .context("No readable streams.")?;
        let v = streams
            .iter()
            .find(|x| x["codec_type"] == "video" && x["disposition"]["attached_pic"] != 1)
            .context("No video track found.")?;
        let mut width = num(&v["width"]) as u32;
        let mut height = num(&v["height"]) as u32;
        if v["side_data_list"]
            .as_array()
            .is_some_and(|l| l.iter().any(|e| num(&e["rotation"]).abs() % 180. == 90.))
        {
            std::mem::swap(&mut width, &mut height);
        }
        let audio = streams
            .iter()
            .filter(|x| x["codec_type"] == "audio")
            .enumerate()
            .map(|(i, a)| Audio {
                index: num(&a["index"]) as u64,
                channels: num(&a["channels"]) as u64,
                codec: a["codec_name"].as_str().unwrap_or("audio").to_string(),
                label: a["tags"]["title"]
                    .as_str()
                    .or_else(|| a["tags"]["handler_name"].as_str())
                    .filter(|v| !v.is_empty() && *v != "SoundHandler")
                    .map(|v| v.chars().take(100).collect())
                    .unwrap_or_else(|| format!("Track {}", i + 1)),
            })
            .collect();
        let format = &value["format"];
        Ok(Info {
            duration: num(&format["duration"]).max(num(&v["duration"])),
            width,
            height,
            size: fs::metadata(file)?.len(),
            video_bps: num(&v["bit_rate"]) as u64,
            video: v["codec_name"].as_str().unwrap_or_default().into(),
            vindex: num(&v["index"]) as u64,
            mp4: file
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("mp4"))
                && format["format_name"]
                    .as_str()
                    .is_some_and(|f| f.contains("mp4")),
            fps: ratio(&v["avg_frame_rate"])
                .or_else(|| ratio(&v["r_frame_rate"]))
                .unwrap_or(30.),
            audio,
        })
    }
    // A window contains one block of interleaved stereo PCM per track in
    // probe order. Keep the tracks separate even when a fader is currently
    // muted, so changing the mix never needs a second decode.
    pub fn monitor_audio(
        &self,
        file: &Path,
        start: u32,
        seconds: u32,
        count: usize,
        cancel: &Cancel,
    ) -> Result<Vec<u8>> {
        ensure!((1..=16).contains(&count), "Invalid audio track count.");
        ensure!((1..=6).contains(&seconds) && start <= 7 * 86400, "Invalid audio window.");
        let frames = seconds * 48_000;
        let size = count * frames as usize * 4;
        // Start slightly early so the resampler and compressed codecs have
        // their history at a boundary. Trim by sample, including leading and
        // trailing silence for delayed tracks and devices that stopped early.
        let pre = if start == 0 { 0 } else { 12_000 };
        let end = pre + frames;
        let mut filter = String::new();
        for i in 0..count {
            filter.push_str(&format!(
                "[0:a:{i}]aresample=48000:async=1:first_pts=0,aformat=sample_fmts=fltp:channel_layouts=stereo,\
                 apad=whole_len={end},atrim=start_sample={pre}:end_sample={end},asetpts=N/SR/TB[a{i}];"
            ));
        }
        for i in 0..count {
            filter.push_str(&format!("[a{i}]"));
        }
        filter.push_str(&format!("concat=n={count}:v=0:a=1[out]"));
        let mut c = self.ffmpeg();
        c.args(["-protocol_whitelist", "file", "-format_whitelist", FORMATS])
            .args(["-threads", "1", "-filter_complex_threads", "1"])
            .arg("-ss")
            .arg((start as f64 - pre as f64 / 48_000.).to_string())
            .arg("-t")
            .arg((end as f64 / 48_000. + 0.25).to_string())
            .arg("-i")
            .arg(file)
            .arg("-filter_complex")
            .arg(filter)
            .args(["-map", "[out]", "-c:a", "pcm_s16le", "-f", "s16le", "pipe:1"]);
        let pcm = run_piped(c, 15, cancel, |_| {}, None, Some(size))?;
        cancelled(cancel)?;
        ensure!(pcm.len() == size, "Incomplete audio window.");
        Ok(pcm)
    }
    pub fn waveform(&self, file: &Path, index: u64, cancel: &Cancel) -> Result<Vec<u8>> {
        const RATE: u64 = 48_000;
        const MAX_BINS: u64 = 3072;
        const MAX_SECONDS: f64 = 86_400.;
        let info = self.probe(file, cancel)?;
        ensure!(info.duration.is_finite() && info.duration > 0., "No readable audio duration.");
        ensure!(info.duration <= MAX_SECONDS, "Waveform unavailable");
        ensure!(info.audio.iter().any(|a| a.index == index), "Audio track not found.");
        cancelled(cancel)?;
        let duration = info.duration;
        let bin = ((info.duration * RATE as f64 / MAX_BINS as f64).ceil() as u64).max(1);
        let bins = ((info.duration * RATE as f64 / bin as f64).ceil() as u64)
            .clamp(1, MAX_BINS) as usize;
        let filter = format!(
            "aresample={RATE}:async=1:first_pts=0,atrim=duration={duration},asetnsamples=n={bin}:p=0,astats=metadata=1:reset=1:measure_perchannel=none:measure_overall=Peak_level,ametadata=mode=print:key=lavfi.astats.Overall.Peak_level:file=-"
        );
        let mut c = self.ffmpeg();
        c.args(["-protocol_whitelist", "file", "-format_whitelist", FORMATS, "-threads", "1", "-i"])
            .arg(file)
            .arg("-map")
            .arg(format!("0:{index}"))
            .args(["-vn", "-filter_threads", "1"])
            .arg("-af")
            .arg(&filter)
            .arg("-t")
            .arg(duration.to_string())
            .args(["-f", "null", "-"]);
        let out = run(c, 120, cancel, |_| {})?;
        cancelled(cancel)?;
        parse_peaks(&out, bins, bin, RATE, cancel)
    }
    pub fn thumbnail(&self, input: &Path, out: &Path) -> Result<()> {
        let mut c = self.ffmpeg();
        c.args([
            "-protocol_whitelist",
            "file",
            "-format_whitelist",
            FORMATS,
            "-threads",
            "1",
            "-i",
        ])
        .arg(input)
        .args([
            "-map",
            "0:v:0",
            "-an",
            "-frames:v",
            "1",
            "-vf",
            "scale=576:324:force_original_aspect_ratio=decrease",
            "-q:v",
            "4",
            "-threads",
            "1",
            "-y",
        ])
        .arg(out);
        run(c, 25, &Cancel::default(), |_| {})?;
        ensure!(fs::metadata(out)?.len() > 0, "Empty thumbnail");
        Ok(())
    }
    pub fn encoders(&self) -> Vec<String> {
        self.encoders
            .get_or_init(|| {
                let mut acc = vec!["libx264".to_string()];
                if cfg!(windows) {
                    for name in ["h264_nvenc", "h264_qsv", "h264_amf"] {
                        let mut c = self.ffmpeg();
                        c.args([
                            "-f",
                            "lavfi",
                            "-i",
                            "color=size=640x360:duration=0.1",
                            "-c:v",
                            name,
                            "-frames:v",
                            "1",
                            "-f",
                            "null",
                            "-",
                        ]);
                        if run(c, 10, &Cancel::default(), |_| {}).is_ok() {
                            acc.push(name.to_string())
                        }
                    }
                }
                acc
            })
            .clone()
    }
    pub fn encoder(&self, choice: &str) -> Result<String> {
        if choice == "libx264" {
            return Ok(choice.into());
        }
        let list = self.encoders();
        if choice.is_empty() || choice == "auto" {
            return Ok(list.get(1).unwrap_or(&list[0]).clone());
        }
        ensure!(
            list.iter().any(|v| v == choice),
            "Selected encoder is unavailable. Try Auto or CPU."
        );
        Ok(choice.into())
    }
    pub fn render(
        &self,
        file: &Path,
        out: &Path,
        o: &Options,
        cancel: &Cancel,
        progress: impl Fn(f64) + Send + Sync,
    ) -> Result<Output> {
        let info = self.probe(file, cancel)?;
        let p = info.plan(o)?;
        if p.copy {
            copy_unique(file, out)?;
            progress(1.);
            return Ok(Output {
                encoder: "Original".into(),
                bytes: info.size,
            });
        }
        let mut encoder = if p.keep_video {
            "libx264".into()
        } else {
            self.encoder(&o.encoder)?
        };
        let mut kbps = p.kbps;
        let mut keep = p.keep_video;
        let mut size_retry = false;
        let mut width = p.w;
        let mut height = p.h;
        for attempt in 0..6 {
            cancelled(cancel)?;
            let tmp = Temp(out.with_file_name(format!(".zipline-{}.mp4", Uuid::new_v4())));
            let mut c = self.ffmpeg();
            c.args(["-progress", "pipe:1"]);
            if p.start > 0. {
                c.arg("-ss").arg(p.start.to_string());
            }
            c.args(["-protocol_whitelist", "file", "-format_whitelist", FORMATS, "-threads", "2"]);
            c.arg("-i")
                .arg(file)
                .arg("-t")
                .arg(p.length.to_string())
                .arg("-map")
                .arg(format!("0:{}", info.vindex));
            if keep {
                c.args(["-c:v", "copy"]);
            } else {
                let fps = if p.fps < info.fps - 0.02 {
                    format!(",fps={}", p.fps)
                } else {
                    String::new()
                };
                c.arg("-vf").arg(format!(
                    "scale={}:{}:force_original_aspect_ratio=decrease:force_divisible_by=2:flags=lanczos,pad={}:{}:(ow-iw)/2:(oh-ih)/2:black,setsar=1{fps},format=yuv420p",
                    width, height, width, height
                ));
                c.args(["-c:v", &encoder]);
                if o.preset == "original" && !size_retry {
                    // A quiet section can make the source average far too low for a busy cut.
                    match encoder.as_str() {
                        "h264_nvenc" => {
                            c.args(["-preset", "p5", "-rc", "vbr", "-cq", "16", "-b:v", "0"])
                        }
                        "h264_qsv" => c.args(["-global_quality", "16"]),
                        "h264_amf" => c.args([
                            "-quality", "quality", "-rc", "cqp", "-qp_i", "16", "-qp_p", "16",
                            "-qp_b", "16",
                        ]),
                        _ => c.args(["-crf", "16", "-preset", "fast", "-threads", "4"]),
                    };
                } else {
                    c.arg("-b:v")
                        .arg(format!("{kbps}k"))
                        .arg("-maxrate")
                        .arg(format!("{}k", kbps.saturating_mul(112) / 100))
                        .arg("-bufsize")
                        .arg(format!("{}k", kbps.saturating_mul(17) / 10));
                    if encoder == "libx264" {
                        c.args(["-preset", "veryfast", "-threads", "4"]);
                    }
                }
            }
            if p.tracks.is_empty() {
                c.arg("-an");
            } else if p.keep_audio && !size_retry {
                c.arg("-map")
                    .arg(format!("0:{}", p.tracks[0]))
                    .args(["-c:a", "copy"]);
            } else {
                if p.tracks.len() == 1 {
                    let id = p.tracks[0];
                    c.arg("-map").arg(format!("0:{id}"));
                    if o.volume(id) != 100 {
                        c.arg("-af").arg(format!("volume={}/100", o.volume(id)));
                    }
                } else {
                    let filter = stereo_mix(p.tracks.iter().map(|&id| (id, o.volume(id))));
                    c.arg("-filter_complex").arg(filter).args(["-map", "[mix]"]);
                }
                c.args(["-c:a", "aac", "-b:a"])
                    .arg(format!("{}k", p.audio_kbps))
                    .args(["-ar", "48000", "-ac", "2"]);
            }
            c.args([
                "-map_metadata",
                "-1",
                "-map_chapters",
                "-1",
                "-movflags",
                "+faststart",
                "-n",
            ])
            .arg(&tmp.0);
            let result = run(c, 86400, cancel, |s| {
                progress((s / p.length).clamp(0., 0.99))
            });
            if result.is_err()
                && encoder != "libx264"
                && (o.encoder == "auto" || o.encoder.is_empty())
                && !keep
            {
                cancelled(cancel)?;
                encoder = "libx264".into();
                continue;
            }
            result?;
            let verify = self.probe(&tmp.0, cancel)?;
            ensure!(
                verify.video == "h264"
                    && verify.width == width
                    && verify.height == height
                    && verify.audio.len() == usize::from(!p.tracks.is_empty())
                    && verify.audio.iter().all(|track| {
                        if p.keep_audio && !size_retry {
                            track.codec == "aac"
                        } else {
                            track.codec == "aac" && track.channels == 2
                        }
                    })
                    && verify.duration >= (p.length - 0.7).max(0.01),
                "Rendered file failed verification."
            );
            if p.target > 0. && verify.size as f64 > p.target * MIB as f64 {
                keep = false;
                let first_retry = !size_retry;
                size_retry = true;
                let audio_kbps = if p.tracks.is_empty() { 0. } else { p.audio_kbps as f64 };
                let target_kbps = (p.target * MIB as f64 * 8. / p.length / 1000.
                    - audio_kbps).max(1.);
                let measured_kbps = (verify.size as f64 * 8. / p.length / 1000.
                    - audio_kbps).max(1.);
                kbps = if first_retry {
                    (target_kbps * 0.91) as u32
                } else {
                    (kbps as f64 * target_kbps / measured_kbps * 0.95) as u32
                };
                if kbps < 160 || attempt >= 3 {
                    if width <= 320 || height <= 180 || attempt >= 5 { break; }
                    let scale = 0.75_f64;
                    width = ((width as f64 * scale) as u32) & !1;
                    height = ((height as f64 * scale) as u32) & !1;
                    kbps = (kbps as f64 * scale * scale).max(160.) as u32;
                }
                continue;
            }
            cancelled(cancel)?;
            if fs::hard_link(&tmp.0, out).is_err() {
                copy_unique(&tmp.0, out)?;
            }
            progress(1.);
            return Ok(Output {
                encoder: if keep { "Video copied".into() } else { encoder },
                bytes: verify.size,
            });
        }
        Err(anyhow!(
            "Could not meet this size target. Shorten the clip or raise the limit."
        ))
    }

    pub fn prepare_replay_upload(
        &self,
        file: &Path,
        destination: &Path,
        cancel: &Cancel,
    ) -> Result<bool> {
        const LIMIT: u64 = 95 * MIB;
        cancelled(cancel)?;
        ensure!(!destination.try_exists()?, "Destination already exists.");
        let info = self.probe(file, cancel)?;
        ensure!(
            info.duration.is_finite()
                && info.duration > 0.0
                && info.width > 0
                && info.height > 0,
            "No readable video duration or dimensions."
        );
        ensure!(info.size > 0, "Source file is empty.");
        let verify = |path: &Path, audio: usize| -> Result<()> {
            cancelled(cancel)?;
            let saved = self.probe(path, cancel)?;
            ensure!(
                !saved.video.is_empty()
                    && saved.audio.len() == audio
                    && saved.audio.iter().all(|track| {
                        track.codec == "aac" && track.channels == 2
                    })
                    && saved.duration.is_finite()
                    && saved.duration > 0.0
                    && saved.duration >= (info.duration - 0.7).max(0.01)
                    && saved.size > 0
                    && saved.size <= LIMIT,
                "Replay upload failed verification."
            );
            cancelled(cancel)
        };
        let render = |path: &Path, created: &mut bool| -> Result<()> {
            cancelled(cancel)?;
            ensure!(!path.try_exists()?, "Destination already exists.");
            self.render(
                file,
                path,
                &Options {
                    preset: "discord".into(),
                    encoder: "auto".into(),
                    force: true,
                    ..Default::default()
                },
                cancel,
                |_| {},
            )?;
            *created = true;
            verify(path, usize::from(!info.audio.is_empty()))
        };
        let mut created = false;
        let result = (|| -> Result<bool> {
            if info.size > LIMIT {
                render(destination, &mut created)?;
                return Ok(true);
            }
            if !self.mix_for_upload_inner(file, destination, cancel, false)? {
                cancelled(cancel)?;
                return Ok(false);
            }
            created = true;
            let size = fs::metadata(destination)?.len();
            if size <= LIMIT {
                verify(destination, 1)?;
                return Ok(true);
            }
            cancelled(cancel)?;
            fs::remove_file(destination)?;
            created = false;
            render(destination, &mut created)?;
            Ok(true)
        })();
        if result.is_err() && created {
            let _ = fs::remove_file(destination);
        }
        result
    }

    pub fn mix_for_upload(
        &self,
        file: &Path,
        destination: &Path,
        cancel: &Cancel,
    ) -> Result<bool> {
        self.mix_for_upload_inner(file, destination, cancel, true)
    }

    fn mix_for_upload_inner(
        &self,
        file: &Path,
        destination: &Path,
        cancel: &Cancel,
        enforce_cap: bool,
    ) -> Result<bool> {
        const LIMIT: u64 = 95 * MIB;
        cancelled(cancel)?;
        let info = self.probe(file, cancel)?;
        ensure!(
            info.duration.is_finite()
                && info.duration > 0.0
                && info.width > 0
                && info.height > 0,
            "No readable video duration or dimensions."
        );
        let render_capped = || -> Result<bool> {
            cancelled(cancel)?;
            ensure!(!destination.try_exists()?, "Destination already exists.");
            let mut created = false;
            let result = (|| -> Result<bool> {
                let output = self.render(
                    file,
                    destination,
                    &Options {
                        preset: "original".into(),
                        encoder: "auto".into(),
                        force: true,
                        ..Default::default()
                    },
                    cancel,
                    |_| {},
                )?;
                created = true;
                ensure!(
                    output.bytes > 0 && output.bytes <= LIMIT,
                    "Upload mix failed verification."
                );
                cancelled(cancel)?;
                Ok(true)
            })();
            if result.is_err() && created {
                let _ = fs::remove_file(destination);
            }
            result
        };
        if enforce_cap && info.size > LIMIT {
            return render_capped();
        }
        if info.audio.len() <= 1 {
            return Ok(false);
        }
        ensure!(!destination.try_exists()?, "Destination already exists.");
        let tmp = Temp(destination.with_file_name(format!(".zipline-{}.mp4", Uuid::new_v4())));
        let filter = stereo_mix(info.audio.iter().map(|a| (a.index, 100)));
        let mut c = self.ffmpeg();
        c.args(["-protocol_whitelist", "file", "-format_whitelist", FORMATS, "-threads", "1", "-i"])
            .arg(file)
            .arg("-map")
            .arg(format!("0:{}", info.vindex))
            .args(["-c:v", "copy", "-filter_complex"])
            .arg(filter)
            .args([
                "-map",
                "[mix]",
                "-c:a",
                "aac",
                "-b:a",
                "256k",
                "-ar",
                "48000",
                "-ac",
                "2",
                "-map_metadata",
                "-1",
                "-map_chapters",
                "-1",
                "-movflags",
                "+faststart",
                "-n",
            ])
            .arg(&tmp.0);
        run(c, 86400, cancel, |_| {})?;
        let verify = self.probe(&tmp.0, cancel)?;
        ensure!(
            verify.video == info.video
                && !verify.video.is_empty()
                && verify.audio.len() == 1
                && verify.audio[0].channels == 2
                && verify.audio[0].codec == "aac"
                && verify.duration.is_finite()
                && verify.duration > 0.0
                && (verify.duration - info.duration).abs() <= 0.7
                && verify.duration >= (info.duration - 0.7).max(0.01),
            "Upload mix failed verification."
        );
        if enforce_cap && verify.size > LIMIT {
            drop(tmp);
            return render_capped();
        }
        cancelled(cancel)?;
        ensure!(!destination.try_exists()?, "Destination already exists.");
        if fs::hard_link(&tmp.0, destination).is_err() {
            copy_unique(&tmp.0, destination)?;
        }
        Ok(true)
    }
}

fn parse_peaks(out: &[u8], bins: usize, bin: u64, rate: u64, cancel: &Cancel) -> Result<Vec<u8>> {
    let mut peaks = vec![0; bins];
    let mut pts = None;
    let mut valid_rows = 0;
    for line in String::from_utf8_lossy(out).lines() {
        cancelled(cancel)?;
        if let Some(rest) = line.strip_prefix("frame:") {
            pts = rest
                .split_whitespace()
                .find_map(|part| part.strip_prefix("pts:"))
                .and_then(|v| v.parse::<u64>().ok())
                .map(|pts| pts as f64 / bin as f64)
                .or_else(|| {
                    rest.split_whitespace()
                        .find_map(|part| part.strip_prefix("pts_time:"))
                        .and_then(|v| v.parse::<f64>().ok())
                        .map(|time| time * rate as f64 / bin as f64)
                });
        } else if let Some(db) = line.strip_prefix("lavfi.astats.Overall.Peak_level=") {
            let Some(row) = pts.take() else { continue };
            let row = row.round();
            if !row.is_finite() || row < 0. || row >= bins as f64 {
                continue;
            }
            let value = if db.trim() == "-inf" {
                0.
            } else {
                let Ok(db) = db.trim().parse::<f64>() else { continue };
                10f64.powf(db / 20.)
            };
            if !value.is_finite() {
                continue;
            }
            valid_rows += 1;
            if value > 0. {
                // Decimal dB formatting can land microscopically below a half-byte boundary.
                let peak = (value * 255. + 1e-5).round().clamp(0., 255.) as u8;
                let row = &mut peaks[row as usize];
                *row = (*row).max(peak);
            }
        }
    }
    ensure!(valid_rows > 0, "No valid waveform peaks.");
    Ok(peaks)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn example() -> Info {
        Info {
            width: 1920,
            height: 1080,
            duration: 20.,
            size: 40 * MIB,
            video: "h264".into(),
            vindex: 0,
            mp4: true,
            fps: 60.,
            video_bps: 16_000_000,
            audio: vec![Audio {
                index: 1,
                label: "Game".into(),
                codec: "aac".into(),
                channels: 2,
            }],
        }
    }
    fn preset(name: &str) -> Options {
        Options {
            preset: name.into(),
            local: true,
            encoder: "libx264".into(),
            ..Default::default()
        }
    }
    #[test]
    fn no_op_and_quality_limits() -> Result<()> {
        let mut i = example();
        for p in ["original", "balanced", "discord", "high"] {
            let plan = i.plan(&preset(p))?;
            assert!(plan.copy);
            assert_eq!(plan.estimate, i.size);
        }
        let p = i.plan(&preset("compact"))?;
        assert!(!p.copy && !p.keep_video);
        assert_eq!((p.w, p.h, p.target), (1280, 720, 50.));
        let p = i.plan(&Options {
            force: true,
            ..preset("balanced")
        })?;
        assert!(!p.copy && !p.keep_video);
        i.width = 540;
        i.height = 960;
        i.fps = 24.;
        i.video = "hevc".into();
        i.mp4 = false;
        let p = i.plan(&preset("balanced"))?;
        assert_eq!((p.w, p.h, p.fps), (540, 960, 24.));
        assert!(!p.copy);
        assert!(i.plan(&preset("original"))?.copy);
        Ok(())
    }
    #[test]
    fn adaptive_and_invalid_plans() -> Result<()> {
        let mut i = example();
        i.size = 1_500 * MIB;
        for (time, h) in [(30., 1080), (180., 720), (450., 480), (900., 360)] {
            i.duration = time;
            let p = i.plan(&preset("discord"))?;
            assert_eq!(p.h, h);
            assert!(p.estimate <= 95 * MIB && !p.copy);
        }
        assert!(i
            .plan(&Options {
                size: Some(1.),
                ..preset("custom")
            })
            .is_err());
        assert!(i
            .plan(&Options {
                audio: Some(vec![9]),
                ..preset("high")
            })
            .is_err());
        assert!(i
            .plan(&Options {
                start: 3.,
                end: Some(2.),
                ..preset("compact")
            })
            .is_err());
        Ok(())
    }
    #[test]
    fn audio_and_trim_rules() -> Result<()> {
        let mut i = example();
        i.audio.push(Audio {
            index: 3,
            label: "Microphone".into(),
            codec: "aac".into(),
            channels: 1,
        });
        let p = i.plan(&preset("balanced"))?;
        assert!(!p.copy && p.keep_video);
        assert_eq!(p.tracks, [1, 3]);
        assert_eq!(p.estimate, 40_884_800);
        let muted = i.plan(&Options {
            audio: Some(vec![]),
            ..preset("original")
        })?;
        assert!(muted.keep_video && !muted.copy && muted.tracks.is_empty());
        let trim = i.plan(&Options {
            start: 1.,
            end: Some(9.),
            audio: Some(vec![3]),
            ..preset("balanced")
        })?;
        assert!(!trim.keep_video && !trim.copy);
        assert_eq!(trim.length, 8.0);
        assert_eq!(trim.tracks, [3]);
        Ok(())
    }
    #[test]
    fn original_levels_and_trims_use_source_indices_and_quality() -> Result<()> {
        let mut i = example();
        i.audio.push(Audio {
            index: 7,
            label: "Mic".into(),
            codec: "aac".into(),
            channels: 1,
        });
        let mut o: Options = serde_json::from_str(r#"{"audio":[7,1]}"#)?;
        assert!(i.plan(&o)?.copy);
        o.volumes.insert("7".into(), 100);
        assert!(i.plan(&o)?.copy);
        o.volumes.insert("7".into(), 25);
        let mix = i.plan(&o)?;
        assert_eq!(mix.tracks, [1, 7]);
        assert!(!mix.copy && mix.keep_video && !mix.keep_audio);
        assert_eq!(mix.audio_kbps, 256);
        o.volumes.insert("7".into(), 0);
        let single = i.plan(&o)?;
        assert_eq!(single.tracks, [1]);
        assert!(!single.copy && single.keep_video && single.keep_audio);
        o.volumes.insert("1".into(), 0);
        let muted = i.plan(&o)?;
        assert!(muted.tracks.is_empty() && !muted.copy && muted.keep_video);
        assert_eq!(muted.audio_kbps, 0);
        o.volumes.insert("1".into(), 1);
        let quiet = i.plan(&o)?;
        assert!(!quiet.copy && quiet.keep_video && !quiet.keep_audio);
        i.width = 3840;
        i.height = 2160;
        i.fps = 120.;
        i.size = 1600 * MIB;
        o.start = 5.;
        o.end = Some(15.);
        let cut = i.plan(&o)?;
        assert_eq!((cut.target, cut.w, cut.h, cut.fps), (95., 3840, 2160, 120.));
        assert!(!cut.copy && !cut.keep_video && !cut.keep_audio);
        assert!(cut.estimate > 95 * MIB);
        Ok(())
    }
    #[test]
    fn invalid_volume_options_are_rejected() {
        let i = example();
        for value in [
            r#"{"volumes":null}"#,
            r#"{"volumes":[]}"#,
            r#"{"volumes":{"1":true}}"#,
            r#"{"volumes":{"1":"50"}}"#,
            r#"{"volumes":{"1":-1}}"#,
            r#"{"volumes":{"1":101}}"#,
            r#"{"volumes":{"1":25.5}}"#,
            r#"{"volumes":{"01":10}}"#,
            r#"{"volumes":{"7":10}}"#,
            r#"{"audio":[],"volumes":{"1":10}}"#,
        ] {
            let result = serde_json::from_str::<Options>(value);
            assert!(!result.is_ok_and(|o| i.plan(&o).is_ok()), "{value}");
        }
    }
    #[test]
    fn preserve_original_and_cancel() -> Result<()> {
        let d = tempfile::tempdir()?;
        let original = d.path().join("Source");
        fs::write(&original, b"original")?;
        let out = d.path().join("Taken");
        fs::write(&out, b"keep me")?;
        assert!(copy_unique(&original, &out).is_err());
        assert_eq!(fs::read(out)?, b"keep me");
        let cancel = Arc::new(AtomicBool::new(true));
        let tools = Tools::from_dir(Path::new(""));
        let p = d.path().join("canceled.mp4");
        let err = tools
            .render(&original, &p, &preset("balanced"), &cancel, |_| {})
            .unwrap_err();
        assert_eq!(err.to_string(), "Canceled");
        assert!(!p.exists());
        Ok(())
    }
    #[test]
    fn waveform_peaks_and_track_selection() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let src = dir.path().join("Wave fixture.mkv");
        let cancel = Cancel::default();
        let tools = Tools::from_dir(Path::new(""));
        let mut c = tools.ffmpeg();
        c.args(["-f", "lavfi", "-i", "testsrc2=s=32x32:r=10:d=2", "-f", "lavfi", "-i", "sine=frequency=440:duration=2:sample_rate=48000", "-f", "lavfi", "-i", "anullsrc=r=48000:cl=stereo:d=2", "-map", "0:v", "-map", "1:a", "-map", "2:a", "-c:v", "libx264", "-preset", "ultrafast", "-c:a", "aac", "-n"])
            .arg(&src);
        run(c, 60, &cancel, |_| {})?;
        let info = tools.probe(&src, &cancel)?;
        assert_eq!(info.audio.len(), 2);
        let tone = tools.waveform(&src, info.audio[0].index, &cancel)?;
        let silence = tools.waveform(&src, info.audio[1].index, &cancel)?;
        assert!((2048..=3072).contains(&tone.len()));
        assert_eq!(tone.len(), silence.len());
        assert!(tone.iter().any(|&v| v > 16));
        assert!(silence.iter().all(|&v| v == 0));
        assert!(tools.waveform(&src, 99, &cancel).is_err());
        assert!(tools.waveform(&src, 0, &cancel).is_err());
        Ok(())
    }
    #[test]
    fn live_audio_keeps_independent_tracks_on_the_video_clock() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let source = dir.path().join("monitor.mp4");
        let cancel = Cancel::default();
        let tools = Tools::from_dir(Path::new(""));
        let mut c = tools.ffmpeg();
        c.args(["-f", "lavfi", "-i", "color=s=32x32:r=10:d=6",
                "-f", "lavfi", "-i", "sine=frequency=400:duration=1:sample_rate=48000",
                "-f", "lavfi", "-i", "sine=frequency=900:duration=6:sample_rate=48000",
                "-itsoffset", "2.5", "-f", "lavfi", "-i", "sine=frequency=1200:duration=1",
                "-map", "0:v", "-map", "1:a", "-map", "2:a", "-map", "3:a",
                "-c:v", "libx264", "-preset", "ultrafast", "-c:a", "aac", "-n"])
            .arg(&source);
        run(c, 60, &cancel, |_| {})?;
        let bytes = 48_000 * 4;
        let first = tools.monitor_audio(&source, 0, 2, 3, &cancel)?;
        let second = tools.monitor_audio(&source, 2, 2, 3, &cancel)?;
        let reference = tools.monitor_audio(&source, 0, 4, 3, &cancel)?;
        assert_eq!(first.len(), bytes * 6);
        let audible = |buf: &[u8]| buf.chunks_exact(4).any(|s| {
            i16::from_le_bytes([s[0], s[1]]).unsigned_abs() > 200
        });
        assert!(audible(&first[..bytes]));
        assert!(!audible(&first[4 * bytes..]));
        assert!(!audible(&second[..2 * bytes]));
        assert!(audible(&second[2 * bytes..4 * bytes]));
        assert!(!audible(&second[4 * bytes..4 * bytes + bytes / 4]));
        assert!(audible(&second[5 * bytes..]));
        // A seek at the window boundary must not insert a gap or play old audio.
        let track = &second[2 * bytes..4 * bytes - bytes / 8];
        let full = &reference[6 * bytes..6 * bytes + track.len()];
        let diff = track.chunks_exact(2).zip(full.chunks_exact(2)).map(|(a, b)| {
            i16::from_le_bytes([a[0], a[1]]).abs_diff(i16::from_le_bytes([b[0], b[1]]))
        }).max().unwrap_or_default();
        assert!(diff <= 4, "audio changed at the splice by {diff}");
        assert!(tools.monitor_audio(&source, 0, 0, 1, &cancel).is_err());
        assert!(tools.monitor_audio(&source, 0, 7, 1, &cancel).is_err());
        assert!(tools.monitor_audio(&source, 0, 2, 17, &cancel).is_err());
        assert!(tools.monitor_audio(&source, u32::MAX, 1, 1, &cancel).is_err());
        cancel.store(true, Ordering::Relaxed);
        assert!(tools.monitor_audio(&source, 0, 2, 3, &cancel).is_err());
        Ok(())
    }
    #[test]
    fn waveform_parser_precision_and_missing_tail() -> Result<()> {
        let cancel = Cancel::default();
        let text = b"frame:0    pts:0       pts_time:0\nlavfi.astats.Overall.Peak_level=-inf\nframe:1    pts:1024    pts_time:0.0213333\nlavfi.astats.Overall.Peak_level=-18.063656\nframe:2    pts:2048    pts_time:0.0426667\nlavfi.astats.Overall.Peak_level=-6.020600\n";
        let peaks = parse_peaks(text, 4, 1024, 48_000, &cancel)?;
        assert_eq!(peaks, [0, 32, 128, 0]);
        let canceled = Arc::new(AtomicBool::new(true));
        assert!(parse_peaks(text, 4, 1024, 48_000, &canceled).is_err());
        Ok(())
    }
    #[test]
    fn waveform_pads_short_and_delayed_tracks() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let src = dir.path().join("Delayed.mkv");
        let cancel = Cancel::default();
        let tools = Tools::from_dir(Path::new(""));
        let mut c = tools.ffmpeg();
        c.args(["-f", "lavfi", "-i", "testsrc2=s=32x32:r=10:d=2", "-f", "lavfi", "-i", "sine=frequency=440:duration=0.25:sample_rate=48000", "-filter_complex", "[1:a]asetpts=PTS+0.5/TB[a]", "-map", "0:v", "-map", "[a]", "-c:v", "libx264", "-preset", "ultrafast", "-c:a", "aac", "-t", "2", "-n"])
            .arg(&src);
        run(c, 60, &cancel, |_| {})?;
        let info = tools.probe(&src, &cancel)?;
        let peaks = tools.waveform(&src, info.audio[0].index, &cancel)?;
        let bin_seconds = info.duration / peaks.len() as f64;
        assert!(peaks[..(0.25 / bin_seconds) as usize].iter().all(|&v| v == 0));
        assert!(peaks.iter().any(|&v| v > 16));
        Ok(())
    }
    #[test]
    fn renders_and_mixes_only_selected_streams() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let src = dir.path().join("Audio fixture.mkv");
        let cancel = Cancel::default();
        let tools = Tools::from_dir(Path::new(""));
        let mut c = tools.ffmpeg();
        c.args([
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=320x180:r=30:d=3",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=300:duration=3",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=1200:duration=3",
            "-map",
            "0",
            "-map",
            "1",
            "-map",
            "2",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-c:a",
            "aac",
            "-n",
        ])
        .arg(&src);
        run(c, 60, &cancel, |_| {})?;
        let bytes = fs::read(&src)?;
        let original = dir.path().join("Copy.mkv");
        tools.render(&src, &original, &preset("original"), &cancel, |_| {})?;
        assert_eq!(bytes, fs::read(&original)?);
        let info = tools.probe(&src, &cancel)?;
        let mut reference = [0.; 2];
        for (label, ids, levels, signal) in [
            ("mix", vec![1, 2], vec![], [1., 1.]),
            ("single", vec![2], vec![], [0., 1.]),
            ("mute", vec![], vec![], [0., 0.]),
            ("adjusted", vec![2, 1], vec![(1, 25), (2, 75)], [0.25, 0.75]),
            ("quiet", vec![2], vec![(2, 25)], [0., 0.25]),
            ("zero", vec![1, 2], vec![(1, 0), (2, 0)], [0., 0.]),
        ] {
            let out = dir.path().join(format!("{label}.mp4"));
            let opt = Options {
                audio: Some(ids),
                volumes: levels.iter().map(|(id, v)| (id.to_string(), *v)).collect(),
                ..preset(if levels.is_empty() {
                    "compact"
                } else {
                    "original"
                })
            };
            let plan = info.plan(&opt)?;
            assert!(plan.keep_video && !plan.copy);
            tools.render(&src, &out, &opt, &cancel, |_| {})?;
            let saved = tools.probe(&out, &cancel)?;
            if signal == [0., 0.] {
                assert!(saved.audio.is_empty());
                continue;
            }
            assert_eq!(saved.audio.len(), 1);
            assert_eq!(saved.audio[0].channels, 2);
            let mut c = tools.ffmpeg();
            c.arg("-i").arg(&out).args([
                "-ss", "0.5", "-t", "1", "-vn", "-ac", "1", "-ar", "48000", "-f", "s16le", "pipe:1",
            ]);
            let raw = run(c, 30, &cancel, |_| {})?;
            let pcm: Vec<_> = raw
                .chunks_exact(2)
                .map(|p| i16::from_le_bytes([p[0], p[1]]) as f64)
                .collect();
            let tone = |freq: f64| {
                let mut s = 0.;
                let mut c = 0.;
                for (i, sample) in pcm.iter().enumerate() {
                    let a = std::f64::consts::TAU * i as f64 * freq / 48000.;
                    s += sample * a.sin();
                    c += sample * a.cos();
                }
                (s * s + c * c).sqrt() / pcm.len() as f64
            };
            let measured = [tone(300.), tone(1200.)];
            if label == "mix" {
                assert!(measured.iter().all(|&v| v > 150.));
                reference = measured;
            }
            for j in 0..2 {
                let ratio = measured[j] / reference[j];
                assert!((ratio - signal[j]).abs() < 0.08, "{label} tone {j}: {ratio}");
            }
        }
        assert_eq!(bytes, fs::read(src)?);
        Ok(())
    }

    fn synthetic_tracks(dir: &Path, tracks: usize, active: &[usize]) -> Result<PathBuf> {
        let src = dir.join(format!("{tracks}-tracks.mp4"));
        let cancel = Cancel::default();
        let tools = Tools::from_dir(Path::new(""));
        if tracks == 0 {
            let mut c = tools.ffmpeg();
            c.args([
                "-f", "lavfi", "-i", "testsrc2=s=64x64:r=10:d=2", "-an", "-c:v",
                "libx264", "-preset", "ultrafast", "-n",
            ])
            .arg(&src);
            run(c, 60, &cancel, |_| {})?;
            return Ok(src);
        }
        let mut c = tools.ffmpeg();
        c.args([
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=64x64:r=10:d=2",
        ]);
        for track in 0..tracks {
            let input = if active.contains(&track) {
                format!(
                    "sine=frequency={}:duration=2:sample_rate=48000",
                    300 + track * 200
                )
            } else {
                "anullsrc=r=48000:cl=stereo:d=2".into()
            };
            c.args(["-f", "lavfi", "-i"]).arg(&input);
        }
        c.args(["-map", "0:v"]);
        for track in 0..tracks {
            c.arg("-map").arg(format!("{}:a", track + 1));
        }
        // Captured tracks are stereo, including silent devices. Use the same
        // channel layout for gain comparisons with a copied solo AAC stream.
        c.args([
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-c:a",
            "aac",
            "-ac",
            "2",
            "-n",
        ])
        .arg(&src);
        run(c, 60, &cancel, |_| {})?;
        Ok(src)
    }

    fn tone_levels(tools: &Tools, file: &Path, tracks: usize, cancel: &Cancel) -> Result<Vec<f64>> {
        let mut c = tools.ffmpeg();
        c.arg("-i").arg(file).args([
            "-ss", "0.5", "-t", "1", "-vn", "-ac", "1", "-ar", "48000", "-f", "s16le",
            "pipe:1",
        ]);
        let raw = run(c, 30, cancel, |_| {})?;
        let pcm: Vec<_> = raw
            .chunks_exact(2)
            .map(|p| i16::from_le_bytes([p[0], p[1]]) as f64)
            .collect();
        anyhow::ensure!(!pcm.is_empty(), "No decoded audio samples.");
        Ok((0..tracks)
            .map(|track| {
                let frequency = 300. + track as f64 * 200.;
                let (mut sine, mut cosine) = (0., 0.);
                for (i, sample) in pcm.iter().enumerate() {
                    let angle = std::f64::consts::TAU * i as f64 * frequency / 48000.;
                    sine += *sample * angle.sin();
                    cosine += *sample * angle.cos();
                }
                (sine * sine + cosine * cosine).sqrt() / pcm.len() as f64
            })
            .collect())
    }

    #[test]
    fn mix_limits_overlaps_without_changing_quiet_parts_or_timing() -> Result<()> {
        let tools = Tools::from_dir(Path::new(""));
        let mut c = tools.ffmpeg();
        // Two identical devices. The left channel overloads for 200 ms, and
        // the right channel marks the exact 100 ms position with an impulse.
        c.args([
            "-f", "lavfi", "-i",
            "aevalsrc='if(between(t,0.2,0.4),0.7,0.02)*sin(2*PI*1000*t)|\
             if(eq(n,4800),0.2,0)':s=48000:d=1,asplit=2[out0][out1]",
            "-filter_complex",
        ])
        .arg(stereo_mix([(0, 100), (1, 100)].into_iter()))
        .args(["-map", "[mix]", "-f", "f32le", "pipe:1"]);
        let raw = run(c, 30, &Cancel::default(), |_| {})?;
        assert_eq!(raw.len(), 48_000 * 8);
        let mut peak = 0f32;
        for (i, frame) in raw.chunks_exact(8).enumerate() {
            let l = f32::from_le_bytes(frame[..4].try_into()?);
            let r = f32::from_le_bytes(frame[4..].try_into()?);
            assert!(l.is_finite() && l.abs() <= 0.892);
            peak = peak.max(l.abs());
            let marker = if i == 4800 { 0.4 } else { 0. };
            assert!((r - marker).abs() < 0.0001, "unexpected right sample at {i}");
            if i == 12 || i == 36_012 {
                assert!((l - 0.04).abs() < 0.0001, "unexpected quiet gain at {i}");
            }
        }
        assert!(peak > 0.88);
        Ok(())
    }

    #[test]
    fn silent_devices_do_not_change_game_level() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let tools = Tools::from_dir(Path::new(""));
        let cancel = Cancel::default();
        for count in [2, 4, 8] {
            let src = synthetic_tracks(dir.path(), count, &[0])?;
            let solo = dir.path().join(format!("solo-{count}.mp4"));
            tools.render(
                &src,
                &solo,
                &Options {
                    audio: Some(vec![1]),
                    ..preset("original")
                },
                &cancel,
                |_| {},
            )?;
            let reference = tone_levels(&tools, &solo, 1, &cancel)?[0];
            assert!(reference > 100.);
            let upload = dir.path().join(format!("upload-{count}.mp4"));
            assert!(tools.prepare_replay_upload(&src, &upload, &cancel)?);
            let edit = dir.path().join(format!("edit-{count}.mp4"));
            tools.render(
                &src,
                &edit,
                &Options {
                    volumes: [("1".to_owned(), 25)].into_iter().collect(),
                    ..preset("original")
                },
                &cancel,
                |_| {},
            )?;
            for (file, gain) in [(&upload, 1.), (&edit, 0.25)] {
                let measured = tone_levels(&tools, file, 1, &cancel)?[0] / reference;
                assert!(
                    (measured - gain).abs() < 0.03,
                    "{count} tracks at gain {gain} produced {measured}"
                );
            }
        }
        Ok(())
    }

    #[test]
    fn synthetic_waveforms_cover_three_and_eight_tracks() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let cancel = Cancel::default();
        let tools = Tools::from_dir(Path::new(""));
        for tracks in [3, 8] {
            let active: Vec<_> = (0..tracks)
                .filter(|track| *track % 2 == 0)
                .collect();
            let src = synthetic_tracks(dir.path(), tracks, &active)?;
            let info = tools.probe(&src, &cancel)?;
            assert_eq!(info.audio.len(), tracks);
            for (track, audio) in info.audio.iter().enumerate() {
                let peaks = tools.waveform(&src, audio.index, &cancel)?;
                if active.contains(&track) {
                    assert!(peaks.iter().any(|&peak| peak > 16), "track {track}");
                } else {
                    assert!(peaks.iter().all(|&peak| peak == 0), "track {track}");
                }
            }
        }
        Ok(())
    }

    #[test]
    fn synthetic_renders_cover_levels_mutes_and_size_targets() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let cancel = Cancel::default();
        let tools = Tools::from_dir(Path::new(""));
        for tracks in [3, 4, 8] {
            let active: Vec<_> = (0..tracks).collect();
            let src = synthetic_tracks(dir.path(), tracks, &active)?;
            let info = tools.probe(&src, &cancel)?;
            let ids: Vec<_> = info.audio.iter().map(|audio| audio.index).collect();
            let levels: BTreeMap<_, _> = ids
                .iter()
                .enumerate()
                .map(|(track, id)| (id.to_string(), if track == 0 { 25 } else { 75 }))
                .collect();
            let out = dir.path().join(format!("levels-{tracks}.mp4"));
            tools.render(
                &src,
                &out,
                &Options {
                    audio: Some(ids.clone()),
                    volumes: levels,
                    ..preset("original")
                },
                &cancel,
                |_| {},
            )?;
            let saved = tools.probe(&out, &cancel)?;
            assert_eq!(saved.audio.len(), 1);
            assert_eq!(saved.audio[0].channels, 2);
            assert_eq!(saved.video, info.video);
            assert_eq!((saved.width, saved.height), (info.width, info.height));
            assert!((saved.duration - info.duration).abs() <= 0.7);
            let measured = tone_levels(&tools, &out, tracks, &cancel)?;
            for track in 1..tracks {
                let ratio = measured[track] / measured[0];
                assert!(
                    (ratio - 3.).abs() < 0.5,
                    "{tracks}-track level {track}: {ratio}"
                );
            }

            let muted_id = ids[0];
            let out = dir.path().join(format!("muted-{tracks}.mp4"));
            tools.render(
                &src,
                &out,
                &Options {
                    audio: Some(ids.iter().copied().filter(|id| *id != muted_id).collect()),
                    ..preset("original")
                },
                &cancel,
                |_| {},
            )?;
            assert_eq!(tools.probe(&out, &cancel)?.audio.len(), 1);
            let measured = tone_levels(&tools, &out, tracks, &cancel)?;
            assert!(measured[0] < 1., "omitted track is audible");
            assert!(measured[1..].iter().all(|level| *level > 16.));

            let out = dir.path().join(format!("volume-zero-{tracks}.mp4"));
            tools.render(
                &src,
                &out,
                &Options {
                    audio: Some(ids.clone()),
                    volumes: [(muted_id.to_string(), 0)].into_iter().collect(),
                    ..preset("original")
                },
                &cancel,
                |_| {},
            )?;
            let saved = tools.probe(&out, &cancel)?;
            assert_eq!(saved.audio.len(), 1);
            let measured = tone_levels(&tools, &out, tracks, &cancel)?;
            assert!(measured[0] < 1., "zero-volume track is audible");
            assert!(measured[1..].iter().all(|level| *level > 16.));

            let out = dir.path().join(format!("all-muted-{tracks}.mp4"));
            tools.render(
                &src,
                &out,
                &Options {
                    audio: Some(vec![]),
                    ..preset("original")
                },
                &cancel,
                |_| {},
            )?;
            assert!(tools.probe(&out, &cancel)?.audio.is_empty());

            let out = dir.path().join(format!("target-{tracks}.mp4"));
            tools.render(
                &src,
                &out,
                &Options {
                    preset: "custom".into(),
                    size: Some(2.),
                    height: Some(144),
                    fps: Some(10.),
                    kbps: Some(200),
                    force: true,
                    ..preset("custom")
                },
                &cancel,
                |_| {},
            )?;
            let saved = tools.probe(&out, &cancel)?;
            assert!(saved.size <= 2 * MIB);
            assert_eq!(saved.audio.len(), 1);
            assert!((saved.duration - info.duration).abs() <= 0.7);
            assert!(tone_levels(&tools, &out, tracks, &cancel)?
                .iter()
                .all(|level| *level > 16.));
        }
        Ok(())
    }

    #[test]
    fn synthetic_upload_mixes_cover_one_three_and_eight_tracks() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let cancel = Cancel::default();
        let tools = Tools::from_dir(Path::new(""));
        for tracks in [1, 3, 8] {
            let active: Vec<_> = (0..tracks)
                .filter(|track| *track % 2 == 0)
                .collect();
            let src = synthetic_tracks(dir.path(), tracks, &active)?;
            let info = tools.probe(&src, &cancel)?;
            let out = dir.path().join(format!("upload-{tracks}.mp4"));
            if tracks == 1 {
                assert!(!tools.mix_for_upload(&src, &out, &cancel)?);
                assert!(!out.try_exists()?);
                fs::write(&out, b"keep me")?;
                assert!(!tools.mix_for_upload(&src, &out, &cancel)?);
                assert_eq!(fs::read(&out)?, b"keep me");
                let canceled = Arc::new(AtomicBool::new(true));
                let canceled_out = dir.path().join("canceled-upload.mp4");
                assert_eq!(
                    tools
                        .mix_for_upload(&src, &canceled_out, &canceled)
                        .unwrap_err()
                        .to_string(),
                    "Canceled"
                );
                assert!(!canceled_out.try_exists()?);
                continue;
            }
            assert!(tools.mix_for_upload(&src, &out, &cancel)?);
            let saved = tools.probe(&out, &cancel)?;
            assert_eq!(saved.video, info.video);
            assert_eq!((saved.width, saved.height), (info.width, info.height));
            assert_eq!(saved.audio.len(), 1);
            assert_eq!(saved.audio[0].codec, "aac");
            assert_eq!(saved.audio[0].channels, 2);
            assert!((saved.duration - info.duration).abs() <= 0.7);
            let measured = tone_levels(&tools, &out, tracks, &cancel)?;
            let reference = measured[0];
            assert!(reference > 16.);
            for (track, level) in measured.iter().enumerate() {
                if active.contains(&track) {
                    assert!(*level > 16., "upload track {track} is silent");
                    assert!((*level / reference - 1.).abs() < 0.15);
                } else {
                    assert!(*level < 1., "silent upload track {track} is audible");
                }
            }
            let before = fs::read(&out)?;
            assert!(tools.mix_for_upload(&src, &out, &cancel).is_err());
            assert_eq!(fs::read(&out)?, before);
        }
        Ok(())
    }

    #[test]
    fn replay_upload_rejects_single_track_and_existing_destination() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let cancel = Cancel::default();
        let tools = Tools::from_dir(Path::new(""));
        let src = synthetic_tracks(dir.path(), 1, &[0])?;
        let original = fs::read(&src)?;
        let out = dir.path().join("single-upload.mp4");
        assert!(!tools.prepare_replay_upload(&src, &out, &cancel)?);
        assert!(!out.try_exists()?);
        assert_eq!(fs::read(&src)?, original);

        fs::write(&out, b"keep me")?;
        let error = tools
            .prepare_replay_upload(&src, &out, &cancel)
            .unwrap_err();
        assert_eq!(error.to_string(), "Destination already exists.");
        assert_eq!(fs::read(&out)?, b"keep me");
        assert_eq!(fs::read(&src)?, original);

        let canceled = Arc::new(AtomicBool::new(true));
        let canceled_out = dir.path().join("canceled-replay.mp4");
        assert_eq!(
            tools
                .prepare_replay_upload(&src, &canceled_out, &canceled)
                .unwrap_err()
                .to_string(),
            "Canceled"
        );
        assert!(!canceled_out.try_exists()?);
        Ok(())
    }

    #[test]
    fn replay_upload_small_mix_copies_video_and_preserves_silence() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let cancel = Cancel::default();
        let tools = Tools::from_dir(Path::new(""));
        let src = synthetic_tracks(dir.path(), 3, &[0, 2])?;
        let original = fs::read(&src)?;
        let info = tools.probe(&src, &cancel)?;
        assert!(info.size <= 95 * MIB);
        assert!(info.plan(&preset("discord"))?.keep_video);
        let forced = info.plan(&Options {
            preset: "discord".into(),
            encoder: "auto".into(),
            force: true,
            ..Default::default()
        })?;
        assert!(!forced.copy && !forced.keep_video);
        assert_eq!(forced.target, 95.);

        let out = dir.path().join("small-replay.mp4");
        assert!(tools.prepare_replay_upload(&src, &out, &cancel)?);
        let saved = tools.probe(&out, &cancel)?;
        assert_eq!(saved.video, info.video);
        assert_eq!((saved.width, saved.height), (info.width, info.height));
        assert_eq!(saved.audio.len(), 1);
        assert_eq!(saved.audio[0].codec, "aac");
        assert_eq!(saved.audio[0].channels, 2);
        assert!(saved.size > 0 && saved.size <= 95 * MIB);
        assert!((saved.duration - info.duration).abs() <= 0.7);
        assert_eq!(fs::read(&src)?, original);

        let video_hash = |path: &Path| -> Result<String> {
            let mut c = tools.ffmpeg();
            c.arg("-i").arg(path).args([
                "-map", "0:v:0", "-c", "copy", "-f", "hash", "-hash", "sha256", "-",
            ]);
            Ok(String::from_utf8(run(c, 30, &cancel, |_| {})?)?
                .trim()
                .to_owned())
        };
        assert_eq!(video_hash(&src)?, video_hash(&out)?);
        let levels = tone_levels(&tools, &out, 3, &cancel)?;
        assert!(levels[0] > 16. && levels[2] > 16.);
        assert!(levels[1] < 1., "silent source track became audible");
        Ok(())
    }

    #[test]
    fn direct_upload_oversized_sources_are_rendered_under_limit() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let cancel = Cancel::default();
        let tools = Tools::from_dir(Path::new(""));
        for tracks in 0..=2 {
            let active: Vec<_> = (0..tracks).collect();
            let src = synthetic_tracks(dir.path(), tracks, &active)?;
            fs::OpenOptions::new()
                .write(true)
                .open(&src)?
                .set_len(95 * MIB + 1)?;
            let source_size = fs::metadata(&src)?.len();
            let out = dir.path().join(format!("direct-oversized-{tracks}.mp4"));
            assert!(tools.mix_for_upload(&src, &out, &cancel)?);
            let saved = tools.probe(&out, &cancel)?;
            assert!(saved.size > 0 && saved.size <= 95 * MIB);
            assert_eq!(saved.audio.len(), usize::from(tracks > 0));
            assert!(saved
                .audio
                .iter()
                .all(|track| track.codec == "aac" && track.channels == 2));
            assert_eq!(fs::metadata(&src)?.len(), source_size);
        }
        Ok(())
    }

    #[test]
    fn replay_upload_oversized_sources_are_rendered_under_limit() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let cancel = Cancel::default();
        let tools = Tools::from_dir(Path::new(""));
        let src = synthetic_tracks(dir.path(), 2, &[0, 1])?;
        let silent = dir.path().join("silent-source.mp4");
        let mut c = tools.ffmpeg();
        c.args([
            "-f", "lavfi", "-i", "testsrc2=s=64x64:r=10:d=2", "-an", "-c:v",
            "libx264", "-preset", "ultrafast", "-n",
        ])
        .arg(&silent);
        run(c, 60, &cancel, |_| {})?;

        for (name, source, expected_audio) in [
            ("oversized-replay.mp4", src, 1),
            ("silent-replay.mp4", silent, 0),
        ] {
            fs::OpenOptions::new()
                .write(true)
                .open(&source)?
                .set_len(95 * MIB + 1)?;
            let source_size = fs::metadata(&source)?.len();
            assert!(source_size > 95 * MIB);
            let info = tools.probe(&source, &cancel)?;
            let plan = info.plan(&Options {
                preset: "discord".into(),
                encoder: "auto".into(),
                force: true,
                ..Default::default()
            })?;
            assert!(!plan.copy && !plan.keep_video);
            assert!(plan.estimate <= 95 * MIB);

            let out = dir.path().join(name);
            assert!(tools.prepare_replay_upload(&source, &out, &cancel)?);
            let saved = tools.probe(&out, &cancel)?;
            assert!(!saved.video.is_empty());
            assert_eq!(saved.audio.len(), expected_audio);
            assert!(saved
                .audio
                .iter()
                .all(|track| track.codec == "aac" && track.channels == 2));
            assert!(saved.size > 0 && saved.size <= 95 * MIB);
            assert!((saved.duration - info.duration).abs() <= 0.7);
            assert_eq!(fs::metadata(&source)?.len(), source_size);
        }
        Ok(())
    }
}
