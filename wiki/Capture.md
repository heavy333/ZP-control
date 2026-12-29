# Capture and shortcuts

![Capture settings for instant replay and audio devices](../resources/Capture.png)

## Instant replay

In **Capture**, set the replay length, resolution and frame rate. Enable **Start replay when a game opens** to let ZP control start and stop replay with the game. Keep ZP control running in the tray. If detection misses a game, use **Add game** and select its executable.

Click **Start replay** or press **Ctrl+Shift+F8**. Press the same shortcut again to stop replay. ZP control uses the active game or the only game it detects. If several games are open, focus the one you want first.

**With no game detected, replay captures the entire active display**, including other apps and notifications. If there is no active window, ZP control uses your primary display. **Include sound** records the selected system output on desktop. Check **Microphone** and any additional devices before starting. The banner shows the display number.

To override game detection, pick a **Window or display** under **Manual capture**. Check the sound and microphone options in that section, then click **Start replay**. The replay stays on that source until you stop it.

Select **Automatic (replay only)** to use game detection again. With this option, **Start replay** uses the sound and microphone settings under **Automatic replay**, even if you start it with a shortcut.

| Default shortcut | Action |
| --- | --- |
| Ctrl+Shift+F8 | Start or stop instant replay on the selected source, detected game or active display |
| Ctrl+Shift+F10 | Save the last part of the current replay as a clip |
| Ctrl+Shift+F9 | Start or stop full recording. When replay is active, stop replay |

To change a binding, open **Settings > Shortcuts**, select the action and press your keys or a mouse side button. Escape cancels. Backspace or Delete clears the binding. Save your changes. A game can still receive a mouse side button you use for clipping.

## Replay notifications

In **Settings > Windows**, use **Show replay tips** to see your shortcut when replay starts and a checkmark when a clip is saved. **ZP control notifications** controls other messages, including startup errors. You can turn the save sound on or off separately.

Banners appear at the top center of the captured display on the desktop and in windowed or borderless games. They follow your Windows animation settings and let clicks pass through to the game.

## Where the replay is kept

While replay is running, expand **Advanced settings**. **Replay buffer** shows how many seconds ZP control keeps and whether it uses RAM or disk. **Frame conversion** shows whether the GPU or CPU prepares frames for the encoder. See [performance and memory use](Performance.md) for measurements and fallback conditions.

Saving a replay keeps the full-quality clip in **On this PC** with separate audio tracks. You can [edit the clip](Editing.md) before sharing it. ZP control [compresses large replays](Sharing.md#local-compression-before-upload) when you choose to upload them.

A saved replay can include up to about two seconds before the start of playback. The player normally skips those frames, but they can still be recovered from the file. For sensitive footage, [trim the clip](Editing.md) and check **Advanced settings > Always re-encode video** before sharing it.

## Picture and sound

- **Game only** captures the game window. In-game chat can be audible.
- **Entire desktop** records everything visible on the chosen display, even after you switch apps.
- **System audio** includes other apps using the selected output. Choosing that output leaves Windows playback settings alone.
- **Microphone** records a separate track. Manual capture and automatic replay remember their own microphone settings.

### Audio devices

Choose an input and output and select **Save changes**. Windows default follows the default device when you start. Game audio follows the game. Use **Refresh devices** after connecting a headset.

To check how loud you’ll sound in a recording, stop any active capture and choose your **Microphone input**.

1. Click **Test mic** and speak at your usual volume for five seconds. Watch the meter as you speak.
2. Click **Play test** and adjust **Microphone volume** while you listen. If you see **Clipping**, lower the slider. You can replay the same sample as often as you like.
3. Choose **Save changes** to use that level for future recordings and replays.

The slider affects the primary microphone in ZP control. Windows volume, game sound and extra devices stay unchanged. At 0% the track is silent, 100% keeps the input level and 200% doubles it. **Reset** returns to 100%.

The sample stays in memory. Changing the input, starting capture, leaving Capture or hiding the app discards it. Testing leaves the **Microphone** checkbox as you set it.

Add up to 6 extra input or output audio devices alongside the primary system or game audio and microphone, for up to 8 stereo tracks total. Extra inputs record microphones or other capture devices. Extra outputs record playback through WASAPI loopback.

ZP control uses WASAPI loopback to record playback outputs without changing Windows audio routing or default devices. Game-only capture uses process loopback for the game, independently of extra output devices. An extra output can include other apps playing through that endpoint, not just the game.

Tracks are ordered as game or system audio, then microphone, then extra devices in the order added. Explicitly named devices use their exact Windows endpoint names as track labels. **Windows default** keeps the labels **System audio** or **Microphone**.

Manual capture and automatic replay share the same extra-device selection. Extra devices keep recording even when primary system audio or the microphone is turned off, so check every selected track before sharing. Disconnected devices stay marked until a refresh removes them or you remove the selection. Missing, ambiguous or duplicate devices fail with an error instead of silently falling back to another device.

## Full recordings

Pick a window or display under **Manual capture** and choose **Start recording** at the top of Capture. Use **Add bookmark** during the session, then **Stop & save**. Open the file marked **RECORDING** under **On this PC** to [edit highlights](Editing.md).

[Wiki](Home.md)
