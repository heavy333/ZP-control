//! This check is intentionally offline. It needs no credentials, desktop or sound device.
use crate::media::{run, Cancel, Options, Temp, Tools, MIB};
use anyhow::{ensure, Context, Result};
use std::fmt::Write as _;
use std::path::Path;

pub fn run_checks(tools: &Tools, dir: &Path) -> Result<()> {
    let report = dir.join("Self-check.txt");
    let mut log = format!(
        "ZP control {} | offline self-check\r\n",
        env!("CARGO_PKG_VERSION")
    );
    std::fs::write(&report, format!("{log}Checking the media tools...\r\n"))?;
    let result = check(tools, dir, &mut log);
    match &result{
        Ok(())=>log.push_str("PASS. This check skips screen capture, audio devices, the app window and your server.\r\n"),
        Err(e)=>{let _=write!(log,"FAILED. {e:#}\r\n");}
    }
    std::fs::write(&report, log)?;
    result
}
fn check(tools: &Tools, dir: &Path, log: &mut String) -> Result<()> {
    let key = crate::core::uid();
    let src = Temp(dir.join(format!("check-{key}.mkv")));
    let out = Temp(dir.join(format!("check-{key}.mp4")));
    let thumb = Temp(dir.join(format!("check-{key}.jpg")));
    let cancel = Cancel::default();
    let mut version = tools.ffmpeg();
    version.arg("-version");
    let v = run(version, 12, &cancel, |_| {})?;
    let v = String::from_utf8_lossy(&v);
    write!(log, "{}\r\n", v.lines().next().unwrap_or("FFmpeg"))?;
    #[cfg(windows)]
    {
        let mut filters = tools.ffmpeg();
        filters.args(["-h", "filter=gfxcapture"]);
        let help = run(filters, 15, &cancel, |_| {})?;
        let text = String::from_utf8_lossy(&help);
        ensure!(
            text.contains("hwnd") && text.contains("hmonitor"),
            "This copy of FFmpeg can't capture a Windows screen. Extract the full ZP control package and try again."
        );
        log.push_str("Windows capture filter available\r\n");
    }
    write!(
        log,
        "Detected encoders: {}\r\n",
        tools.encoders().join(", ")
    )?;
    let mut source = tools.ffmpeg();
    source
        .args([
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=640x360:r=30:d=5",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=340:duration=5",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=700:duration=5",
            "-map",
            "0:v",
            "-map",
            "1:a",
            "-map",
            "2:a",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-c:a",
            "aac",
            "-n",
        ])
        .arg(&src.0);
    run(source, 60, &cancel, |_| {}).context("Generating a test clip")?;
    let info = tools
        .probe(&src.0, &cancel)
        .context("Reading with FFprobe")?;
    ensure!(
        info.audio.len() == 2 && info.width == 640,
        "Expected video with two audio tracks."
    );
    tools
        .thumbnail(&src.0, &thumb.0)
        .context("Making the library thumbnail")?;
    write!(
        log,
        "Test clip and thumbnail: {} bytes, {} audio tracks\r\n",
        info.size,
        info.audio.len()
    )?;
    let opts = Options {
        preset: "custom".into(),
        encoder: "libx264".into(),
        size: Some(1.0),
        start: 1.,
        end: Some(4.0),
        audio: Some(vec![info.audio[1].index]),
        local: true,
        ..Default::default()
    };
    let rendered = tools
        .render(&src.0, &out.0, &opts, &cancel, |_| {})
        .context("Trimming the test clip")?;
    let check = tools.probe(&out.0, &cancel)?;
    ensure!(
        check.mp4
            && check.video == "h264"
            && check.audio.len() == 1
            && check.audio[0].codec == "aac"
            && (check.duration - 3.).abs() < 0.12
            && rendered.bytes <= MIB,
        "Expected a 3-second H.264 MP4 with one AAC audio track, up to 1 MiB."
    );
    write!(
        log,
        "Trim and encode: {:.2} s, {} bytes, H.264 + AAC, one selected track\r\n",
        check.duration, rendered.bytes
    )?;
    Ok(())
}
#[cfg(test)]
mod tests {
    #[test]
    fn offline_checks() -> anyhow::Result<()> {
        let d = tempfile::tempdir()?;
        super::run_checks(
            &crate::media::Tools::from_dir(std::path::Path::new("")),
            d.path(),
        )?;
        assert_eq!(std::fs::read_dir(d.path())?.count(), 1);
        assert!(std::fs::read_to_string(d.path().join("Self-check.txt"))?.contains("PASS."));
        Ok(())
    }
}
