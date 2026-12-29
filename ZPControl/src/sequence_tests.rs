use crate::{
    core::Core,
    media::{run, Cancel, Options, SequencePart, Tools, MIB},
};
use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    fs,
    path::Path,
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

const LOW_HZ: f64 = 300.;
const HIGH_HZ: f64 = 900.;
const SAMPLE_RATE: f64 = 48_000.;
const DURATION_TOLERANCE: f64 = 0.08;

fn tools() -> Tools {
    Tools::from_dir(Path::new(""))
}

fn options() -> Options {
    Options {
        preset: "original".into(),
        encoder: "libx264".into(),
        local: true,
        export_only: true,
        force: true,
        ..Default::default()
    }
}

fn part(
    file: &Path,
    start: f64,
    end: f64,
    audio: Vec<u64>,
    volumes: &[(u64, u8)],
) -> SequencePart {
    SequencePart {
        file: file.to_owned(),
        start,
        end,
        audio,
        volumes: volumes
            .iter()
            .map(|(id, level)| (id.to_string(), *level))
            .collect(),
    }
}

fn color_clip(
    tools: &Tools,
    path: &Path,
    color: &str,
    video_seconds: f64,
    tone: Option<(f64, f64)>,
) -> Result<()> {
    let cancel = Cancel::default();
    let mut command = tools.ffmpeg();
    command
        .args(["-f", "lavfi", "-i"])
        .arg(format!("color=c={color}:s=64x64:r=10:d={video_seconds}"));
    if let Some((frequency, audio_seconds)) = tone {
        command.args(["-f", "lavfi", "-i"]).arg(format!(
            "sine=frequency={frequency}:duration={audio_seconds}:sample_rate=48000"
        ));
    }
    command.args(["-map", "0:v"]);
    if tone.is_some() {
        command.args(["-map", "1:a", "-c:a", "aac", "-ac", "2"]);
    } else {
        command.arg("-an");
    }
    command
        .args([
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-crf",
            "18",
            "-t",
        ])
        .arg(video_seconds.to_string())
        .arg("-n")
        .arg(path);
    run(command, 60, &cancel, |_| {})?;
    ensure!(fs::metadata(path)?.len() > 0, "Empty fixture");
    Ok(())
}

fn two_tone_clip(tools: &Tools, path: &Path, seconds: f64) -> Result<()> {
    let cancel = Cancel::default();
    let mut command = tools.ffmpeg();
    command
        .args(["-f", "lavfi", "-i"])
        .arg(format!("testsrc2=s=64x64:r=10:d={seconds}"));
    for frequency in [LOW_HZ, HIGH_HZ] {
        command.args(["-f", "lavfi", "-i"]).arg(format!(
            "sine=frequency={frequency}:duration={seconds}:sample_rate=48000"
        ));
    }
    command
        .args([
            "-map", "0:v", "-map", "1:a", "-map", "2:a", "-c:v", "libx264", "-preset",
            "ultrafast", "-crf", "18", "-c:a", "aac", "-ac", "2", "-t",
        ])
        .arg(seconds.to_string())
        .arg("-n")
        .arg(path);
    run(command, 60, &cancel, |_| {})?;
    ensure!(fs::metadata(path)?.len() > 0, "Empty fixture");
    Ok(())
}

fn render(tools: &Tools, parts: &[SequencePart], out: &Path, cancel: &Cancel) -> Result<()> {
    let output = tools.render_sequence(parts, out, &options(), cancel, |_| {})?;
    let bytes = fs::metadata(out)?.len();
    ensure!(output.bytes == bytes, "Output size does not match the file");
    ensure!(!output.encoder.is_empty(), "Missing encoder in output");
    ensure!(bytes > 0 && bytes < 32 * MIB, "Unexpected output size: {bytes}");
    Ok(())
}

fn render_error(
    tools: &Tools,
    parts: &[SequencePart],
    out: &Path,
    cancel: &Cancel,
) -> Result<String> {
    match tools.render_sequence(parts, out, &options(), cancel, |_| {}) {
        Ok(_) => bail!("Invalid sequence rendered {}", out.display()),
        Err(error) => {
            ensure!(!out.exists(), "Failed sequence left {}", out.display());
            Ok(error.to_string())
        }
    }
}

fn assert_duration(tools: &Tools, path: &Path, cancel: &Cancel, expected: f64) -> Result<()> {
    let actual = tools.probe(path, cancel)?.duration;
    ensure!(
        actual.is_finite() && (actual - expected).abs() <= DURATION_TOLERANCE,
        "Duration {actual} does not match {expected}"
    );
    Ok(())
}

fn decode_audio(tools: &Tools, path: &Path, cancel: &Cancel) -> Result<Vec<i16>> {
    let mut command = tools.ffmpeg();
    command.arg("-i").arg(path).args([
        "-vn", "-ac", "1", "-ar", "48000", "-f", "s16le", "pipe:1",
    ]);
    let raw = run(command, 60, cancel, |_| {})?;
    ensure!(!raw.is_empty() && raw.len() % 2 == 0, "Invalid PCM output");
    Ok(raw
        .chunks_exact(2)
        .map(|sample| i16::from_le_bytes([sample[0], sample[1]]))
        .collect())
}

fn decode_video(tools: &Tools, path: &Path, cancel: &Cancel) -> Result<()> {
    let mut command = tools.ffmpeg();
    command
        .arg("-i")
        .arg(path)
        .args(["-map", "0:v:0", "-an", "-f", "null", "-"]);
    run(command, 60, cancel, |_| {})?;
    Ok(())
}

fn tone(samples: &[i16], start: f64, end: f64, frequency: f64) -> f64 {
    let first = (start * SAMPLE_RATE).max(0.) as usize;
    let last = ((end * SAMPLE_RATE) as usize).min(samples.len());
    assert!(first < last, "Empty tone window {start}..{end}");
    let (mut sine, mut cosine) = (0., 0.);
    for (offset, sample) in samples[first..last].iter().enumerate() {
        let angle = std::f64::consts::TAU * (first + offset) as f64 * frequency / SAMPLE_RATE;
        sine += f64::from(*sample) * angle.sin();
        cosine += f64::from(*sample) * angle.cos();
    }
    (sine * sine + cosine * cosine).sqrt() / (last - first) as f64
}

fn rgb_at(tools: &Tools, path: &Path, seconds: f64, cancel: &Cancel) -> Result<[f64; 3]> {
    let mut command = tools.ffmpeg();
    command
        .arg("-ss")
        .arg(seconds.to_string())
        .arg("-i")
        .arg(path)
        .args([
            "-frames:v", "1", "-an", "-f", "rawvideo", "-pix_fmt", "rgb24", "pipe:1",
        ]);
    let raw = run(command, 30, cancel, |_| {})?;
    ensure!(
        raw.len() == 64 * 64 * 3,
        "Expected one RGB frame, got {} bytes",
        raw.len()
    );
    let mut sums = [0_u64; 3];
    for pixel in raw.chunks_exact(3) {
        for channel in 0..3 {
            sums[channel] += u64::from(pixel[channel]);
        }
    }
    Ok(sums.map(|sum| sum as f64 / (64. * 64.)))
}

fn assert_dominant(rgb: [f64; 3], channel: usize, label: &str) {
    let other = (0..3)
        .filter(|&candidate| candidate != channel)
        .map(|candidate| rgb[candidate])
        .fold(0., f64::max);
    assert!(
        rgb[channel] > 100. && rgb[channel] > other + 50.,
        "Wrong color for {label}: {rgb:?}"
    );
}

fn app(dir: &Path) -> Result<Arc<Core>> {
    Core::new(
        dir.join("data"),
        dir.join("videos"),
        tools(),
        Arc::new(|_, _| {}),
    )
}

fn core_options() -> Value {
    json!({
        "local": true,
        "exportOnly": true,
        "force": true,
        "preset": "original",
        "encoder": "libx264"
    })
}

fn json_part(
    id: &str,
    start: f64,
    end: f64,
    audio: &[u64],
    volumes: &[(u64, u8)],
) -> Value {
    let volumes: BTreeMap<String, u8> = volumes
        .iter()
        .map(|(id, level)| (id.to_string(), *level))
        .collect();
    json!({
        "id": id,
        "start": start,
        "end": end,
        "audio": audio,
        "volumes": volumes
    })
}

fn wait_done(app: &Core, id: &str) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        {
            let state = app.data.lock();
            let job = state
                .jobs
                .iter()
                .find(|job| job.id == id)
                .context("Sequence job disappeared")?;
            match job.stage.as_str() {
                "Done" => return Ok(()),
                "Failed" | "Canceled" | "Interrupted" => {
                    bail!("Sequence job {}: {}", job.stage, job.error)
                }
                _ => {}
            }
        }
        ensure!(Instant::now() < deadline, "Sequence job timed out");
        thread::sleep(Duration::from_millis(25));
    }
}

#[test]
fn reordered_colors_have_exact_total_duration() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let tools = tools();
    let cancel = Cancel::default();
    let red = dir.path().join("red.mp4");
    let green = dir.path().join("green.mp4");
    let blue = dir.path().join("blue.mp4");
    for (path, color) in [(&red, "red"), (&green, "green"), (&blue, "blue")] {
        color_clip(&tools, path, color, 1., None)?;
    }
    let parts = vec![
        part(&blue, 0., 1., vec![], &[]),
        part(&red, 0., 1., vec![], &[]),
        part(&green, 0., 1., vec![], &[]),
    ];
    let out = dir.path().join("reordered.mp4");
    render(&tools, &parts, &out, &cancel)?;
    assert_duration(&tools, &out, &cancel, 3.)?;
    let info = tools.probe(&out, &cancel)?;
    assert_eq!((info.width, info.height), (64, 64));
    assert!(info.audio.is_empty());
    for (seconds, channel, label) in [(0.5, 2, "blue"), (1.5, 0, "red"), (2.5, 1, "green")] {
        assert_dominant(rgb_at(&tools, &out, seconds, &cancel)?, channel, label);
    }
    decode_video(&tools, &out, &cancel)
}

#[test]
fn sequence_audio_is_aac_and_volume_ratios_are_independent() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let tools = tools();
    let cancel = Cancel::default();
    let source = dir.path().join("two-tones.mp4");
    two_tone_clip(&tools, &source, 2.)?;
    let info = tools.probe(&source, &cancel)?;
    ensure!(info.audio.len() == 2, "Fixture needs two audio tracks");
    let low = info.audio[0].index;
    let high = info.audio[1].index;

    let reference = dir.path().join("reference.mp4");
    render(
        &tools,
        &[part(&source, 0., 2., vec![low, high], &[])],
        &reference,
        &cancel,
    )?;
    let reference_info = tools.probe(&reference, &cancel)?;
    ensure!(reference_info.audio.len() == 1, "Missing mixed AAC track");
    assert_eq!(reference_info.audio[0].codec, "aac");
    assert_eq!(reference_info.audio[0].channels, 2);
    assert_duration(&tools, &reference, &cancel, 2.)?;
    let reference_pcm = decode_audio(&tools, &reference, &cancel)?;
    let reference_levels = [
        tone(&reference_pcm, 0.4, 1.6, LOW_HZ),
        tone(&reference_pcm, 0.4, 1.6, HIGH_HZ),
    ];
    ensure!(
        reference_levels.iter().all(|&level| level > 100.),
        "Fixture tones are not audible: {reference_levels:?}"
    );

    let adjusted = dir.path().join("adjusted.mp4");
    render(
        &tools,
        &[part(
            &source,
            0.,
            2.,
            vec![low, high],
            &[(low, 25), (high, 100)],
        )],
        &adjusted,
        &cancel,
    )?;
    let adjusted_info = tools.probe(&adjusted, &cancel)?;
    ensure!(adjusted_info.audio.len() == 1, "Missing adjusted AAC track");
    assert_eq!(adjusted_info.audio[0].codec, "aac");
    let adjusted_pcm = decode_audio(&tools, &adjusted, &cancel)?;
    let adjusted_levels = [
        tone(&adjusted_pcm, 0.4, 1.6, LOW_HZ),
        tone(&adjusted_pcm, 0.4, 1.6, HIGH_HZ),
    ];
    for (index, expected) in [0.25, 1.].into_iter().enumerate() {
        let ratio = adjusted_levels[index] / reference_levels[index];
        ensure!(
            (ratio - expected).abs() < 0.08,
            "Tone {index} ratio {ratio}, expected {expected}"
        );
    }
    Ok(())
}

#[test]
fn all_silent_and_video_only_sequences_remain_playable() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let tools = tools();
    let cancel = Cancel::default();
    let source = dir.path().join("source.mp4");
    two_tone_clip(&tools, &source, 2.)?;
    let info = tools.probe(&source, &cancel)?;
    let low = info.audio[0].index;
    let high = info.audio[1].index;

    let silent = dir.path().join("silent.mp4");
    render(
        &tools,
        &[
            part(
                &source,
                0.,
                1.,
                vec![low, high],
                &[(low, 0), (high, 0)],
            ),
            part(
                &source,
                1.,
                2.,
                vec![low, high],
                &[(low, 0), (high, 0)],
            ),
        ],
        &silent,
        &cancel,
    )?;
    assert!(tools.probe(&silent, &cancel)?.audio.is_empty());
    assert_duration(&tools, &silent, &cancel, 2.)?;
    decode_video(&tools, &silent, &cancel)?;

    let video_only = dir.path().join("video-only.mp4");
    render(
        &tools,
        &[part(&source, 0., 2., vec![], &[])],
        &video_only,
        &cancel,
    )?;
    assert!(tools.probe(&video_only, &cancel)?.audio.is_empty());
    assert_duration(&tools, &video_only, &cancel, 2.)?;
    decode_video(&tools, &video_only, &cancel)
}

#[test]
fn short_audio_does_not_shift_a_later_clip_early() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let tools = tools();
    let cancel = Cancel::default();
    let short = dir.path().join("short-audio.mp4");
    let normal = dir.path().join("normal-audio.mp4");
    color_clip(&tools, &short, "red", 2., Some((LOW_HZ, 0.4)))?;
    color_clip(&tools, &normal, "blue", 1.5, Some((HIGH_HZ, 1.5)))?;
    let short_info = tools.probe(&short, &cancel)?;
    let normal_info = tools.probe(&normal, &cancel)?;
    ensure!(short_info.audio.len() == 1 && normal_info.audio.len() == 1);
    assert_duration(&tools, &short, &cancel, 2.)?;

    let out = dir.path().join("joined.mp4");
    render(
        &tools,
        &[
            part(&short, 0., 2., vec![short_info.audio[0].index], &[]),
            part(&normal, 0., 1.5, vec![normal_info.audio[0].index], &[]),
        ],
        &out,
        &cancel,
    )?;
    assert_duration(&tools, &out, &cancel, 3.5)?;
    ensure!(tools.probe(&out, &cancel)?.audio.len() == 1);
    let pcm = decode_audio(&tools, &out, &cancel)?;
    ensure!(
        pcm.len() as f64 >= 3.2 * SAMPLE_RATE,
        "Audio ended before the later clip"
    );
    let early = tone(&pcm, 0.5, 1.8, HIGH_HZ);
    let later = tone(&pcm, 2.2, 3.2, HIGH_HZ);
    ensure!(later > 100., "Later clip audio is missing: {later}");
    ensure!(
        early < later * 0.03 + 1.,
        "Later clip audio shifted early: early={early}, later={later}"
    );
    Ok(())
}

#[test]
fn repeated_sources_ranges_and_mixes_stay_independent() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let tools = tools();
    let cancel = Cancel::default();
    let source = dir.path().join("repeated.mp4");
    two_tone_clip(&tools, &source, 2.)?;
    let info = tools.probe(&source, &cancel)?;
    let low = info.audio[0].index;
    let high = info.audio[1].index;
    let parts = vec![
        part(
            &source,
            0.,
            1.,
            vec![low, high],
            &[(low, 100), (high, 0)],
        ),
        part(
            &source,
            1.,
            2.,
            vec![low, high],
            &[(low, 0), (high, 100)],
        ),
        part(
            &source,
            0.,
            1.,
            vec![low, high],
            &[(low, 25), (high, 100)],
        ),
        part(
            &source,
            0.,
            1.,
            vec![low, high],
            &[(low, 100), (high, 0)],
        ),
    ];
    let out = dir.path().join("repeated-output.mp4");
    render(&tools, &parts, &out, &cancel)?;
    assert_duration(&tools, &out, &cancel, 4.)?;
    let pcm = decode_audio(&tools, &out, &cancel)?;
    ensure!(pcm.len() as f64 >= 3.85 * SAMPLE_RATE, "Audio ended early");
    let windows = [(0.15, 0.85), (1.15, 1.85), (2.15, 2.85), (3.15, 3.85)];
    let low_levels: Vec<f64> = windows
        .iter()
        .map(|&(start, end)| tone(&pcm, start, end, LOW_HZ))
        .collect();
    let high_levels: Vec<f64> = windows
        .iter()
        .map(|&(start, end)| tone(&pcm, start, end, HIGH_HZ))
        .collect();
    ensure!(low_levels[0] > 100. && high_levels[0] < low_levels[0] * 0.05);
    ensure!(high_levels[1] > 100. && low_levels[1] < high_levels[1] * 0.05);
    let low_ratio = low_levels[2] / low_levels[0];
    let high_ratio = high_levels[2] / high_levels[1];
    ensure!((low_ratio - 0.25).abs() < 0.1, "Low ratio {low_ratio}");
    ensure!((high_ratio - 1.).abs() < 0.1, "High ratio {high_ratio}");
    ensure!((low_levels[3] / low_levels[0] - 1.).abs() < 0.1);
    ensure!(high_levels[3] < low_levels[3] * 0.05);
    Ok(())
}

#[test]
fn invalid_sequences_fail_closed_without_clobber_or_orphans() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let tools = tools();
    let source = dir.path().join("validation.mp4");
    two_tone_clip(&tools, &source, 3.)?;
    let cancel = Cancel::default();
    let info = tools.probe(&source, &cancel)?;
    let low = info.audio[0].index;
    let high = info.audio[1].index;
    let missing = dir.path().join("missing.mp4");
    let rejected = dir.path().join("rejected");
    fs::create_dir(&rejected)?;

    let cases: Vec<Vec<SequencePart>> = vec![
        vec![],
        (0..33)
            .map(|_| part(&source, 0., 1., vec![low], &[]))
            .collect(),
        vec![part(&source, -0.01, 1., vec![low], &[])],
        vec![part(&source, 0., -0.01, vec![low], &[])],
        vec![part(&source, 1., 0.5, vec![low], &[])],
        vec![part(&source, 0., 0.049, vec![low], &[])],
        vec![part(&source, 2., 2.049999998, vec![low], &[])],
        vec![part(
            &source,
            0.,
            info.duration + 0.1,
            vec![low],
            &[],
        )],
        vec![part(&source, f64::NAN, 1., vec![low], &[])],
        vec![part(&source, 0., f64::NAN, vec![low], &[])],
        vec![part(&missing, 0., 1., vec![], &[])],
        vec![part(&source, 0., 1., vec![u64::MAX], &[])],
        vec![part(&source, 0., 1., vec![u64::MAX, u64::MAX], &[])],
        vec![part(&source, 0., 1., vec![low, low], &[])],
        vec![part(&source, 0., 1., vec![low], &[(low, 101)])],
        vec![part(&source, 0., 1., vec![low], &[(high, 50)])],
    ];
    for (index, parts) in cases.iter().enumerate() {
        let out = rejected.join(format!("case-{index}.mp4"));
        render_error(&tools, parts, &out, &Cancel::default())?;
    }

    let existing = rejected.join("existing.mp4");
    fs::write(&existing, b"keep me")?;
    tools
        .render_sequence(
            &[part(&source, 0., 1., vec![low], &[])],
            &existing,
            &options(),
            &cancel,
            |_| {},
        )
        .unwrap_err();
    assert_eq!(fs::read(&existing)?, b"keep me");

    let canceled = Cancel::default();
    canceled.store(true, std::sync::atomic::Ordering::Relaxed);
    let canceled_out = rejected.join("canceled.mp4");
    let message = render_error(
        &tools,
        &[part(&source, 0., 1., vec![low], &[])],
        &canceled_out,
        &canceled,
    )?;
    assert_eq!(message, "Canceled");
    let entries = fs::read_dir(&rejected)?.collect::<std::result::Result<Vec<_>, _>>()?;
    ensure!(entries.len() == 1 && entries[0].path() == existing, "Orphan output left behind");

    // This valid control proves the checks above did not pass because FFmpeg failed.
    // The decimal pair also exercises the required 1e-9 duration tolerance.
    let boundary = dir.path().join("boundary.mp4");
    render(
        &tools,
        &[part(&source, 2., 2.05, vec![low], &[])],
        &boundary,
        &cancel,
    )?;
    let boundary_info = tools.probe(&boundary, &cancel)?;
    ensure!(
        boundary_info.duration >= 0.04 && boundary_info.duration <= 0.25,
        "Unexpected boundary duration {}",
        boundary_info.duration
    );
    Ok(())
}

#[test]
fn core_sequence_save_copy_preserves_every_source() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let app = app(dir.path())?;
    let cancel = Cancel::default();
    let first = app.clips.join("first.mp4");
    let second = app.clips.join("second.mp4");
    color_clip(&app.tools, &first, "red", 1., Some((LOW_HZ, 1.)))?;
    color_clip(&app.tools, &second, "blue", 1., Some((HIGH_HZ, 1.)))?;
    let first_bytes = fs::read(&first)?;
    let second_bytes = fs::read(&second)?;
    app.ingest_recording(first.clone(), "Game", vec![])?;
    app.ingest_recording(second.clone(), "Game", vec![])?;
    let first_id = app
        .data
        .lock()
        .library
        .iter()
        .find(|item| item.file == first)
        .context("Missing first id")?
        .id
        .clone();
    let second_id = app
        .data
        .lock()
        .library
        .iter()
        .find(|item| item.file == second)
        .context("Missing second id")?
        .id
        .clone();
    let first_info = app.tools.probe(&first, &cancel)?;
    let second_info = app.tools.probe(&second, &cancel)?;
    let first_audio = first_info.audio[0].index;
    let second_audio = second_info.audio[0].index;
    app.data.lock().settings["removeAfterUpload"] = json!(true);

    let request = json!({
        "id": first_id.as_str(),
        "sequence": [
            json_part(&first_id, 0., 1., &[first_audio], &[]),
            json_part(&second_id, 0., 1., &[second_audio], &[(second_audio, 25)])
        ],
        "options": core_options()
    });
    let mut forged = request.clone();
    forged["removeRecording"] = json!(true);
    forged["confirmDiscardOriginal"] = json!(true);
    app.enqueue(&forged).unwrap_err();
    assert!(app.data.lock().jobs.is_empty());
    assert_eq!(fs::read_dir(&app.exports)?.count(), 0);
    assert_eq!(fs::read(&first)?, first_bytes);
    assert_eq!(fs::read(&second)?, second_bytes);

    let id = app
        .enqueue(&request)?
        .as_str()
        .context("Missing sequence job id")?
        .to_owned();
    wait_done(&app, &id)?;
    let entries = fs::read_dir(&app.exports)?.collect::<std::result::Result<Vec<_>, _>>()?;
    ensure!(entries.len() == 1, "Expected one export: {entries:?}");
    let output = entries[0].path();
    ensure!(
        output.extension().and_then(|extension| extension.to_str()) == Some("mp4"),
        "Export is not MP4"
    );
    assert_duration(&app.tools, &output, &cancel, 2.)?;

    let state = app.data.lock();
    ensure!(state.jobs.len() == 1, "Unexpected job count");
    let job = &state.jobs[0];
    ensure!(!job.remove_after_upload && !job.local_removed);
    ensure!(!job.recording_confirmed, "Forged confirmation was accepted");
    ensure!(state.library.iter().any(|item| item.file == output));
    ensure!(state.library.iter().any(|item| item.file == first));
    ensure!(state.library.iter().any(|item| item.file == second));
    drop(state);
    assert_eq!(fs::read(&first)?, first_bytes);
    assert_eq!(fs::read(&second)?, second_bytes);
    Ok(())
}

#[test]
fn core_rejects_malformed_sequences_and_forged_cleanup_without_jobs() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let app = app(dir.path())?;
    let cancel = Cancel::default();
    let source = dir.path().join("root.mp4");
    color_clip(&app.tools, &source, "green", 1., Some((LOW_HZ, 1.)))?;
    let original = fs::read(&source)?;
    let added = app.ingest(vec![source.clone()], false, "Game")?;
    let root_id = added[0]["id"].as_str().context("Missing root id")?;
    let info = app.tools.probe(&source, &cancel)?;
    let audio = info.audio[0].index;
    let base = json!({
        "id": root_id,
        "sequence": [json_part(root_id, 0., 1., &[audio], &[])],
        "options": core_options()
    });
    let mut cases = Vec::new();

    let mut null_sequence = base.clone();
    null_sequence["sequence"] = Value::Null;
    cases.push(null_sequence);

    let mut empty = base.clone();
    empty["sequence"] = json!([]);
    cases.push(empty);

    let mut wrong_type = base.clone();
    wrong_type["sequence"] = json!({"parts": []});
    cases.push(wrong_type);

    let mut bad_range = base.clone();
    bad_range["sequence"][0]["start"] = json!(-0.01);
    cases.push(bad_range);

    let mut forged_path = base.clone();
    let forged_part = forged_path["sequence"][0]
        .as_object_mut()
        .context("Missing sequence part")?;
    forged_part.insert("file".into(), json!(&source));
    cases.push(forged_path);

    let mut bad_audio = base.clone();
    bad_audio["sequence"][0]["audio"] = json!([audio, audio]);
    cases.push(bad_audio);

    let mut malformed_audio = base.clone();
    malformed_audio["sequence"][0]["audio"] = json!({"id": audio});
    cases.push(malformed_audio);

    let mut too_many = base.clone();
    too_many["sequence"] = Value::Array(vec![base["sequence"][0].clone(); 33]);
    cases.push(too_many);

    for field in ["removeRecording", "confirmDiscardOriginal"] {
        let mut forged_cleanup = base.clone();
        forged_cleanup[field] = json!(true);
        cases.push(forged_cleanup);
    }

    app.data.lock().settings["removeAfterUpload"] = json!(true);
    for request in cases {
        let before_jobs = app.data.lock().jobs.len();
        let before_library = app.data.lock().library.len();
        app.enqueue(&request).unwrap_err();
        assert_eq!(app.data.lock().jobs.len(), before_jobs);
        assert_eq!(app.data.lock().library.len(), before_library);
        assert_eq!(fs::read_dir(&app.exports)?.count(), 0);
        assert_eq!(fs::read(&source)?, original);
    }
    Ok(())
}
