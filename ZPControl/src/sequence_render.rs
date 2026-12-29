use super::{
    cancelled, copy_unique, run, unique_file, Cancel, Info, Options, Output, Temp, Tools, FORMATS,
    MIB,
};
use anyhow::{anyhow, bail, ensure, Context, Result};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::Command,
    sync::mpsc,
    thread,
};
use uuid::Uuid;

#[derive(Clone, Debug)]
pub struct SequencePart {
    pub file: PathBuf,
    pub start: f64,
    pub end: f64,
    pub audio: Vec<u64>,
    pub volumes: BTreeMap<String, u8>,
}

struct Part {
    start: f64,
    duration: f64,
    video: u64,
    audio: Vec<(u64, u8)>,
}

#[derive(Clone, Copy)]
struct Layout {
    width: u32,
    height: u32,
    fps: f64,
    target: f64,
    kbps: u32,
    audio_kbps: u32,
}

fn layout(infos: &[Info], durations: &[f64], o: &Options, audible: bool) -> Result<Layout> {
    let total: f64 = durations.iter().sum();
    ensure!(total.is_finite() && total > 0., "Invalid sequence duration.");
    let first = infos.first().context("No sequence sources.")?;
    let source_fps = infos.iter().fold(0.0_f64, |fps, info| {
        fps.max(if info.fps.is_finite() && info.fps > 0. { info.fps } else { 30. })
    });
    ensure!(source_fps.is_finite() && source_fps > 0., "Invalid source frame rate.");
    let (target, mut height, requested_fps) = match o.preset.as_str() {
        "original" => (
            if o.export_only { 0. } else { 95. },
            first.width.min(first.height),
            source_fps,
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
    ensure!(
        o.preset != "custom"
            || (o.size.is_none_or(|v| v.is_finite() && (1. ..=16384.).contains(&v))
                && o.height.is_none_or(|v| (144..=4320).contains(&v))
                && o.fps.is_none_or(|v| v.is_finite() && (10. ..=144.).contains(&v))
                && o.kbps.is_none_or(|v| (100..=150000).contains(&v))),
        "Choose a valid custom size, height, frame rate and bitrate."
    );
    let shortest = durations.iter().copied().fold(f64::INFINITY, f64::min);
    let base_fps = requested_fps.min(source_fps);
    let fps = base_fps.max(if shortest * base_fps < 1. {
        (1. / shortest).ceil().min(144.)
    } else {
        0.
    });
    let audio_kbps = if !audible { 0 } else if o.preset == "original" { 256 } else { 160 };
    let available = ((target * MIB as f64 * 8. * 0.965 / total / 1000.) as u32)
        .saturating_sub(audio_kbps);
    if o.preset == "discord" {
        height = match available {
            5200.. => 1080,
            2350.. => 720,
            1050.. => 480,
            _ => 360,
        };
    }
    // The first source owns the canvas orientation. Other sources are scaled
    // and padded into it without enlarging the first source.
    let factor = (height as f64 / first.width.min(first.height) as f64).min(1.);
    let even = |value: u32| {
        2 * ((value as f64 * factor / 2.).floor() as u32).max(1)
    };
    let (width, height) = (even(first.width), even(first.height));
    let cap = match o.preset.as_str() {
        "custom" => o.kbps.unwrap_or(15000).clamp(100, 150000),
        "original" => infos.iter()
            .map(|info| info.size as f64 * 8. / info.duration / 1000.)
            .fold(0., f64::max).max(1000.) as u32,
        _ => (width as f64 * height as f64 * fps.min(90.)
            * if o.preset == "high" { 0.17 } else { 0.128 } / 1000.).round().max(1000.) as u32,
    };
    let kbps = if target > 0. && o.preset != "original" { cap.min(available) } else { cap };
    ensure!(kbps >= 180, "Target too small. Shorten the sequence or choose a larger size.");
    Ok(Layout { width, height, fps, target, kbps, audio_kbps })
}

fn validate(parts: &[SequencePart], infos: &[Info]) -> Result<Vec<Part>> {
    let mut result = Vec::with_capacity(parts.len());
    for (index, (part, info)) in parts.iter().zip(infos).enumerate() {
        let number = index + 1;
        ensure!(
            part.start.is_finite() && part.end.is_finite()
                && part.start >= 0. && part.end <= info.duration
                && part.end - part.start + 1e-9 >= 0.05,
            "Invalid range for sequence part {number}."
        );
        let mut selected = BTreeSet::new();
        for id in &part.audio {
            ensure!(
                info.audio.iter().any(|track| track.index == *id) && selected.insert(*id),
                "Audio track {id} is missing or repeated in sequence part {number}."
            );
        }
        for (key, level) in &part.volumes {
            let id = key.parse::<u64>().ok().filter(|id| {
                !key.is_empty() && key.bytes().all(|b| b.is_ascii_digit())
                    && id.to_string() == key.as_str()
            });
            ensure!(
                id.is_some_and(|id| selected.contains(&id)) && *level <= 100,
                "Choose a volume from 0 to 100 for each selected track in sequence part {number}."
            );
        }
        let audio = part.audio.iter().copied().filter_map(|id| {
            let level = part.volumes.get(&id.to_string()).copied().unwrap_or(100);
            (level > 0).then_some((id, level))
        }).collect();
        result.push(Part {
            start: part.start,
            duration: part.end - part.start,
            video: info.vindex,
            audio,
        });
    }
    Ok(result)
}

fn filter_script(parts: &[Part], layout: Layout, audible: bool) -> String {
    let mut graph = String::new();
    let mut video_labels = String::new();
    let mut audio_labels = String::new();
    let mut frame_end = 0u64;
    let mut sample_end = 0u64;
    let mut elapsed = 0.;
    for (index, part) in parts.iter().enumerate() {
        // Round cumulative endpoints so many short parts do not accumulate drift.
        elapsed += part.duration;
        let target = (elapsed * layout.fps).round() as u64;
        let frames = target.saturating_sub(frame_end).max(1);
        frame_end = frame_end.saturating_add(frames);
        let target = (elapsed * 48000.).round() as u64;
        let samples = target.saturating_sub(sample_end).max(1);
        sample_end = sample_end.saturating_add(samples);
        graph.push_str(&format!(
            "[{index}:{}]setpts=PTS-STARTPTS,trim=duration={:.9},scale={}:{}:force_original_aspect_ratio=decrease:force_divisible_by=2:flags=lanczos,pad={}:{}:(ow-iw)/2:(oh-ih)/2:black,setsar=1,fps={:.9},tpad=stop_mode=clone:stop_duration={:.9},trim=end_frame={frames},setpts=N/({:.9}*TB),format=yuv420p[v{index}];\n",
            part.video, part.duration, layout.width, layout.height, layout.width, layout.height,
            layout.fps, part.duration + 1. / layout.fps + 0.1, layout.fps
        ));
        video_labels.push_str(&format!("[v{index}]"));
        if !audible { continue; }

        // Always provide a finite stereo source. This keeps silent, delayed,
        // short and exhausted tracks exactly one segment long.
        graph.push_str(&format!(
            "anullsrc=r=48000:cl=stereo:d={:.9},aformat=sample_fmts=fltp:channel_layouts=stereo,apad=whole_len={samples},atrim=end_sample={samples},asetpts=N/SR/TB[s{index}];\n",
            part.duration
        ));
        for (track, (id, level)) in part.audio.iter().enumerate() {
            graph.push_str(&format!(
                "[{index}:{id}]aresample=48000:async=1:first_pts=0,aformat=sample_fmts=fltp:channel_layouts=stereo"
            ));
            if *level != 100 { graph.push_str(&format!(",volume={level}/100")); }
            graph.push_str(&format!("[t{index}_{track}];\n"));
        }
        graph.push_str(&format!("[s{index}]"));
        for track in 0..part.audio.len() {
            graph.push_str(&format!("[t{index}_{track}]"));
        }
        graph.push_str(&format!(
            "amix=inputs={}:duration=longest:normalize=0[m{index}];\n[m{index}]alimiter=limit=0.891:attack=5:release=50:level=0:latency=1,apad=whole_len={samples},atrim=end_sample={samples},asetpts=N/SR/TB[a{index}];\n",
            part.audio.len() + 1
        ));
        audio_labels.push_str(&format!("[a{index}]"));
    }
    graph.push_str(&format!(
        "{video_labels}concat=n={}:v=1:a=0[vraw];\n[vraw]setpts=N/({:.9}*TB),fps={:.9},format=yuv420p[vout]",
        parts.len(), layout.fps, layout.fps
    ));
    if audible {
        graph.push_str(&format!(
            ";\n{audio_labels}concat=n={}:v=0:a=1[acat];\n[acat]asetpts=PTS-STARTPTS,apad=whole_len={sample_end},atrim=end_sample={sample_end},asetpts=N/SR/TB[aout]",
            parts.len()
        ));
    }
    graph
}

// `run` requires Send + Sync progress callbacks, while the public sequence API
// intentionally accepts any Fn(f64). Only numeric progress crosses this scope;
// the caller's closure stays on the calling thread.
fn render_run(
    command: Command,
    cancel: &Cancel,
    total: f64,
    progress: &dyn Fn(f64),
) -> Result<()> {
    let (send, receive) = mpsc::sync_channel::<f64>(32);
    thread::scope(|scope| -> Result<()> {
        let worker = {
            let send = send.clone();
            let cancel = cancel;
            scope.spawn(move || {
                run(command, 86400, cancel, move |seconds| {
                    let _ = send.send(seconds);
                })
            })
        };
        drop(send);
        let mut callback_error = None;
        for seconds in receive {
            if callback_error.is_none() {
                progress((seconds / total).clamp(0., 0.99));
                if let Err(error) = cancelled(cancel) {
                    callback_error = Some(error);
                }
            }
        }
        let render_result = worker
            .join()
            .unwrap_or_else(|_| Err(anyhow!("Media renderer stopped.")));
        if let Some(error) = callback_error {
            return Err(error);
        }
        render_result?;
        cancelled(cancel)
    })
}

impl Tools {
    pub fn render_sequence(
        &self,
        parts: &[SequencePart],
        out: &Path,
        o: &Options,
        cancel: &Cancel,
        progress: impl Fn(f64),
    ) -> Result<Output> {
        cancelled(cancel)?;
        ensure!(!out.try_exists()?, "Destination already exists.");
        ensure!((1..=32).contains(&parts.len()), "Choose between 1 and 32 sequence parts.");

        // Probe every distinct source before creating any output or temp file.
        let mut unique = BTreeMap::<PathBuf, Info>::new();
        for part in parts {
            cancelled(cancel)?;
            if !unique.contains_key(&part.file) {
                let info = self.probe(&part.file, cancel).with_context(|| {
                    format!("Cannot probe sequence source {}.", part.file.display())
                })?;
                ensure!(
                    info.duration.is_finite() && info.duration > 0.
                        && info.width > 0 && info.height > 0,
                    "No readable video duration or dimensions in {}.", part.file.display()
                );
                unique.insert(part.file.clone(), info);
            }
        }
        let infos: Vec<Info> = parts.iter().map(|part| unique[&part.file].clone()).collect();
        let validated = validate(parts, &infos)?;
        let audible = validated.iter().any(|part| !part.audio.is_empty());
        let durations: Vec<f64> = validated.iter().map(|part| part.duration).collect();
        let mut layout = layout(&infos, &durations, o, audible)?;
        let total: f64 = durations.iter().sum();
        let mut encoder = self.encoder(&o.encoder)?;
        let mut kbps = layout.kbps;
        let mut size_retry = false;

        for attempt in 0..6 {
            cancelled(cancel)?;
            let tmp = Temp(out.with_file_name(format!(".zipline-{}.mp4", Uuid::new_v4())));
            let filter = Temp(out.with_file_name(format!(".zipline-{}.filter", Uuid::new_v4())));
            let mut file = unique_file(&filter.0)?;
            file.write_all(filter_script(&validated, layout, audible).as_bytes())
                .context("Cannot write sequence filter script.")?;
            drop(file);
            let mut c = self.ffmpeg();
            c.args(["-progress", "pipe:1"]);
            // One input per part gives repeated files independent seeks and
            // audio selections. Labels use each input's absolute stream index.
            for (source, part) in parts.iter().zip(&validated) {
                c.args(["-protocol_whitelist", "file", "-format_whitelist", FORMATS]);
                c.args(["-threads", if parts.len() > 4 { "1" } else { "2" }]);
                if part.start > 0. { c.arg("-ss").arg(part.start.to_string()); }
                c.arg("-t").arg(part.duration.to_string()).arg("-i").arg(&source.file);
            }
            c.args(["-filter_complex_threads", "4", "-/filter_complex"])
                .arg(&filter.0).args(["-map", "[vout]"]);
            if audible { c.args(["-map", "[aout]"]); } else { c.arg("-an"); }
            c.args(["-c:v", &encoder, "-pix_fmt", "yuv420p"]);
            if o.preset == "original" && !size_retry {
                match encoder.as_str() {
                    "h264_nvenc" => { c.args(["-preset", "p5", "-rc", "vbr", "-cq", "16", "-b:v", "0"]); }
                    "h264_qsv" => { c.args(["-global_quality", "16"]); }
                    "h264_amf" => { c.args(["-quality", "quality", "-rc", "cqp", "-qp_i", "16", "-qp_p", "16", "-qp_b", "16"]); }
                    _ => { c.args(["-crf", "16", "-preset", "fast", "-threads", "4"]); }
                }
            } else {
                c.arg("-b:v").arg(format!("{kbps}k"))
                    .arg("-maxrate").arg(format!("{}k", kbps.saturating_mul(112) / 100))
                    .arg("-bufsize").arg(format!("{}k", kbps.saturating_mul(17) / 10));
                if encoder == "libx264" { c.args(["-preset", "veryfast", "-threads", "4"]); }
            }
            if audible {
                c.args(["-c:a", "aac", "-b:a"]).arg(format!("{}k", layout.audio_kbps))
                    .args(["-ar", "48000", "-ac", "2"]);
            }
            c.args(["-map_metadata", "-1", "-map_chapters", "-1", "-movflags", "+faststart", "-n"])
                .arg(&tmp.0);
            let result = render_run(c, cancel, total, &progress);
            if result.is_err() && encoder != "libx264" && (o.encoder == "auto" || o.encoder.is_empty()) {
                cancelled(cancel)?;
                encoder = "libx264".into();
                continue;
            }
            result?;
            let verify = self.probe(&tmp.0, cancel)?;
            ensure!(
                verify.video == "h264" && verify.width == layout.width && verify.height == layout.height
                    && verify.audio.len() == usize::from(audible)
                    && verify.audio.iter().all(|track| track.codec == "aac" && track.channels == 2)
                    && verify.duration.is_finite() && (verify.duration - total).abs() <= 0.7,
                "Rendered sequence failed verification."
            );
            if layout.target > 0. && verify.size as f64 > layout.target * MIB as f64 {
                let first_retry = !size_retry;
                size_retry = true;
                let audio_kbps = layout.audio_kbps as f64;
                let target_kbps = (layout.target * MIB as f64 * 8. / total / 1000.
                    - audio_kbps).max(1.);
                let measured_kbps = (verify.size as f64 * 8. / total / 1000.
                    - audio_kbps).max(1.);
                kbps = if first_retry {
                    (target_kbps * 0.91) as u32
                } else {
                    (kbps as f64 * target_kbps / measured_kbps * 0.95) as u32
                };
                if kbps < 160 || attempt >= 3 {
                    if layout.width <= 320 || layout.height <= 180 || attempt >= 5 { break; }
                    let scale = 0.75_f64;
                    layout.width = ((layout.width as f64 * scale) as u32) & !1;
                    layout.height = ((layout.height as f64 * scale) as u32) & !1;
                    kbps = (kbps as f64 * scale * scale).max(160.) as u32;
                }
                continue;
            }
            cancelled(cancel)?;
            ensure!(!out.try_exists()?, "Destination already exists.");
            let mut created = false;
            let published = (|| -> Result<()> {
                cancelled(cancel)?;
                ensure!(!out.try_exists()?, "Destination already exists.");
                if fs::hard_link(&tmp.0, out).is_ok() {
                    created = true;
                } else {
                    copy_unique(&tmp.0, out)?;
                    created = true;
                }
                cancelled(cancel)?;
                Ok(())
            })();
            if let Err(error) = published {
                if created {
                    let _ = fs::remove_file(out);
                }
                return Err(error);
            }
            progress(1.);
            return Ok(Output { encoder, bytes: verify.size });
        }
        Err(anyhow!("Could not meet this size target. Shorten the sequence or raise the limit."))
    }
}
