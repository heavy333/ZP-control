# Instant replay performance

Open **Capture > Advanced settings** while replay is running to see which encoder is active, where frames are converted and whether the replay is in RAM or on disk.

## What changed in 0.2.0

In 0.1.2, ZP control downloaded each frame from the GPU to convert it before sending it back to the hardware encoder. On supported adapters, FFmpeg can now pass the frame directly to NVENC or AMF. Quick Sync uses a mapped surface and its video processor. If the hardware path fails to start, ZP control retries with the old conversion path.

Instant replay keeps compressed H.264 and AAC packets in a rolling buffer. When you save a clip, ZP control holds on to the packets for that time range and writes them to an MP4 in the background. You can keep playing while it saves. The video and audio are copied without re-encoding.

### Memory and disk use

The longest enabled replay shortcut counts toward the buffer length. For example, binding a 60 second shortcut with replay set to 30 seconds keeps enough footage for either shortcut.

The buffer grows as packets arrive. Its budget includes the selected bitrate, each enabled audio track and room for keyframes and bitrate spikes. If that would require over 512 MiB or more than one sixth of available physical memory at startup, ZP control uses temporary files. It also retries on disk if the in-memory stream fails to start. A save can hold on to older packets until it finishes. The budget applies to the rolling buffer, so total process memory can be higher.

Full recordings still use temporary files for recovery. Stopping instant replay discards unsaved footage.

## Windows measurements

One paired run on a Ryzen 5 5600X and an RTX 4070, with the bundled FFmpeg 9.1 and NVENC. Each cell shows **0.1.2 → 0.2.0**. Save time is the median of three six-second clips per setting.

| Setting | CPU | Working set | Save time | Temporary replay data |
| --- | ---: | ---: | ---: | ---: |
| 1080p60, 14 Mb/s | 5.04% → 0.37% | 279 → 121 MiB | 1,286 → 285 ms | 1.29 → 0 GiB/h |
| 1440p60, 25 Mb/s | 9.87% → 0.71% | 333 → 143 MiB | 1,317 → 289 ms | 1.39 → 0 GiB/h |
| 1440p120, 38 Mb/s | 18.38% → 1.11% | 339 → 145 MiB | 1,890 → 288 ms | 1.95 → 0 GiB/h |

| Setting | GPU 3D | Video encode | Dedicated GPU memory |
| --- | ---: | ---: | ---: |
| 1080p60 | 8.1% → 3.1% | 11.4% → 11.1% | 229 → 162 MiB |
| 1440p60 | 12.1% → 3.6% | 19.7% → 19.3% | 334 → 294 MiB |
| 1440p120 | 19.1% → 6.8% | 40.9% → 37.0% | 362 → 405 MiB |

Dedicated GPU memory increased by 43 MiB at 1440p120. The Windows copy engine counter read zero in both builds, so it couldn't tell us how much data moved between the GPU and CPU.

### Picture and sound

- All 18 clips decoded to 360 frames at 60 fps or 720 frames at 120 fps, with no gaps in presentation timestamps. All kept two separate AAC tracks.
- A frame counter in the test window let us count repeated images. The average per six-second clip changed from 56 to 62 at 1080p60, 55 to 77 at 1440p60 and 270 to 256 at 1440p120. The test window and desktop compositor also affect those counts. The output frame rate alone doesn't tell us how many different images a game delivered.
- In the new build the last image was within 28 ms of the save request in all nine clips. The median offset between the flash and each audio track was within 19 ms per clip. The timing check used generated tones, so it excludes device latency.
- A separate 1080p60 run saved three 60 second clips. Each decoded to 3,600 frames. The capture process averaged 28.1 MiB between seconds 64 and 74 and 28.3 MiB between seconds 78 and 89, excluding FFmpeg.

### Test conditions

The test used Windows Graphics Capture on a moving chart with a frame counter and a flash timed to two audio signals. It exercised the Rust capture code in a release build with uploads turned off. CPU is process time for the capture core and FFmpeg divided by total machine capacity. Working set combines both processes. Neither includes the test window or WebView2.

Resource samples cover about 11 seconds before the first save. Disk rates extrapolate temporary file growth before pruning. They exclude saved MP4s and unrelated Windows writes. Gameplay with more motion can use a different bitrate. Save time runs from the capture command through adding the file to the local library. It excludes keyboard delivery and upload time.

These tests didn't measure in-game FPS or 1% lows. AMD and Intel hardware were unavailable for this comparison.

[Capture and shortcuts](Capture.md) · [Capture code](../ZPControl/src/capture.rs) · [Replay buffer](../ZPControl/src/replay.rs) · [Wiki](Home.md)
