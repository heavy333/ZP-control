# Sharing and storage

## Choose what leaves the PC

Replays, recordings, highlights, imports and files from watched folders stay in **On this PC** until you upload them. Connecting a Zipline account does not send anything you saved offline.

1. Open a clip in **On this PC**.
2. Trim the video, adjust volume or mute any tracks you want to leave out. Choose **Play selection** to check the cut and hear the mix.
3. Choose **Share on Zipline**. The thumbnail shows **Processing** while ZP control prepares, uploads and checks the file. Open **Transfers** for progress or errors.

A standard Zipline server needs no extra software. ZP control shows the link once Zipline accepts and assembles the upload. A server can also ask ZP control to wait while it finishes processing a video. In that case, the link appears only when the server reports that the video is ready. **Stop checking** pauses the wait on this PC. Choose **Recheck** in Transfers to check the same upload again without sending the file twice.

To keep the original after sharing, turn off **Remove local clips after verification** in **Settings > Sharing**. This option starts on and applies to eligible recordings, replays and highlights shared from the editor. Imports, favorites and files made with **Save copy** stay on your PC.

When you [split or merge clips](Editing.md#edit-a-sequence), **Save copy** and **Share on Zipline** each produce one new MP4. ZP control keeps the source clips even if you have **Remove local clips after verification** turned on.

## Local compression before upload

When you share a large replay, ZP control compresses it locally toward 95 MiB, just under 100 MB. It uses a hardware encoder when available and can lower the resolution to fit. Each retry starts from the original, keeping your trim and audio choices. A failed upload or compression attempt leaves the local original intact.

## Local mixing before upload

Local captures have a separate stereo track for each device. ZP control combines the selected tracks on your PC before uploading a replay or recording. The Zipline copy has one stereo soundtrack. A silent microphone or extra output leaves the game volume unchanged.

The shared copy cannot be split back into separate device tracks. Keep the local original if you plan to adjust them later.

## Verification

ZP control verifies the uploaded file before removing an eligible local original, including after local mixing. It downloads the upload to compare its contents, which uses additional bandwidth. If mixing or verification fails, ZP control keeps the local file. If the server converted the video, ZP control needs a compatible server receipt for that conversion. Without a matching file or receipt, it keeps the local copy. Open **Transfers > Needs attention** for details.

When you share a single-clip edit with cleanup on, a separate confirmation explains what will be lost. Once the full original is gone, you cannot restore the sections you cut out or the tracks you removed. Cancel to continue editing.

## Find a file

- **Library** shows files on your connected Zipline server. Search by title. If there are no results, ZP control tries the short filename from the link.
- **On this PC** shows local imports, recordings and saved clips. Open **Settings > On this PC** for storage locations. Recordings and exports normally live under `Videos\Zipline`.
- Use **Favorites** or the **Games** filter to narrow the list. Open a preview in **Library** and use the arrows beside it to move between files.

Recent thumbnails stay in memory while the app refreshes the list. Disconnecting, switching accounts or quitting clears the preview cache.

## Delete several files

1. In **Library** or **On this PC**, choose **Select** and click the files you want to delete. You can also start with **Ctrl+click** or the checkbox on a thumbnail.
2. **Shift+click** selects a range. **Ctrl+A** selects all eligible files in the filtered view. If the Library has several pages, **Select page** and **Ctrl+A** cover just the current page. Changing page, tab or filter clears the selection.
3. Choose **Delete** or press the **Delete** key. Review the filenames and locations, then confirm. **Cancel** returns to the selection. **Escape** exits selection mode.

**Library** deletes the Zipline copies and breaks their shared links. Local copies stay on disk. **On this PC** permanently deletes the selected videos, pictures and audio files from their original folders, bypassing the Recycle Bin. Zipline copies and links stay available.

**Stop** cancels the remaining work. A request already sent to Zipline can still finish. If a file could not be deleted, it stays selected while it remains in view.

## Delete a video

If you move or delete a file in Explorer, return to **On this PC**. ZP control removes the old entry when it can read the folder and confirm the file is gone. Your Zipline copy and shared link stay intact. If the drive or folder is offline, the entry stays until ZP control can check it again.

If both copies are linked, the dialog lists **This PC** and **Zipline**. Check the locations to remove. The current location starts checked. Check both to remove both copies. Clear both to disable Delete.

Deleting a local video bypasses the Recycle Bin. Deleting the Zipline copy breaks the shared link. Check **Details** before confirming.

[Wiki](Home.md)
