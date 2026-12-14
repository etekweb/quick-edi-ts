# Quick EdiTS

On Windows x64, run the Quick EdiTS setup executable in `dist` and open Quick EdiTS from the Start menu. Setup installs for the current user under `%LOCALAPPDATA%\Programs\Quick EdiTS`. To uninstall, use Windows Settings → Apps → Installed apps.

For portable use, launch `dist\quick-edi-ts.exe`. Keep `ffmpeg.exe` and `ffprobe.exe` beside it.

1. Open a completed MPEG-2 transport or program stream.
2. Drag the timeline to preview a still frame. Use Set start and Set end, or type HH:MM:SS.mmm, MM:SS.mmm or seconds. Go seeks to a typed time.
3. For Get clip, the green range is the output. For Remove segments, select each unwanted range and click Add removal. Only orange ranges are removed. Overlaps are merged. Click × to undo a range.
4. Save a copy to a new filename or select Replace original and confirm. Replacement is permanent. Save a copy first if the recording is important.

## Playback

Use **Play** and **Pause** below the timeline. Dragging the playhead, stepping or using Go pauses playback. Leave the checkbox clear to play the entire recording from the playhead.

- In **Get clip**, check **Lock playback to selected clip** to start inside the selection and stop at its end.
- In **Remove segments**, check **Skip removed segments** to jump over the orange ranges. Use **Add removal** to include a range in this preview.

On Windows, use the audio menu beside **Play** to switch tracks during playback or select **Mute**. The first track plays by default. This choice is independent of the export audio settings.

After playback ends, press **Play** again to restart at the first included frame. The checkbox affects only the preview.

## Export behavior

Same as source retains the MPEG transport or program stream container family, MPEG-2 video, and supported audio codecs (AC-3, E-AC-3, MP2, MP3, AAC). MP4 and MKV use H.264 and AAC. All exports re-encode. Quality, file size, interlacing, broadcast metadata, captions, and transport packet layout may change. Cuts are limited by video frame and audio packet boundaries. Preview audio is mixed to stereo.

**Interlacing** applies to both editing modes, including replacement. The preview shows the original footage.

- **Preserve** is the default for Same as source and Replace original. It enables interlaced MPEG-2 encoding when the recording reports a field order. Progressive or unknown sources use the default encoder settings.
- **Off** uses the previous export behavior. It skips deinterlacing and can leave combing visible.
- **Auto** uses BWDIF on frames flagged as interlaced. **Force** processes every frame, useful when flags are missing.
- With Auto or Force, **Standard** gives one frame per input frame. **Smooth** gives one frame per deinterlaced field (29.97 to 59.94 fps) and can increase file size. MP4 and MKV default to Auto with Smooth.

For recordings with multiple audio tracks, choose **Save a copy** to show the **Audio track** menu for **Same as source**, **MP4** or **MKV**. Keep **All tracks** (the default) or select one track by number, language, codec and channel layout where available. **Replace original** always keeps all audio tracks.

Designed for a single TV program. Copies include the first video. Separate subtitle, data and additional video streams are omitted. For such recordings replacement is disabled. Recordings with timestamp discontinuities or reception errors may have inaccurate seeking or fail verification.

Keep enough free space for the entire output. FFmpeg writes a temporary file beside the destination. The app checks duration and audio track count, checks original-format streams, and checks source size and modification time before replacement. Export copy can overwrite an existing file after confirmation. The original recording can only be overwritten with Replace original. If the destination changes during encoding, export again to confirm it. The progress bar measures encoded output against the duration of the kept ranges. Elapsed time continues during skipped footage, so the remaining time estimate can fluctuate. Verification and saving have separate status messages. Both modes allow FFmpeg to recover from imperfect input packets. Replacement also decodes the complete temporary video and all audio tracks with strict error handling. This second pass has its own progress percentage. It checks decodability but cannot guarantee sync or restore lost broadcast content.

Choose Cancel export and confirm to stop encoding or verification, discard the partial output and keep editing. Decline to continue exporting. Closing the editor during an export also asks for confirmation and discards the edit selections if you exit. Once final saving begins, cancellation is disabled.

## Build and test

### Windows installer

Install stable Rust for Windows x64 (MSVC) and [NSIS 3](https://nsis.sourceforge.io/Download). Download the [Gyan FFmpeg release essentials ZIP](https://www.gyan.dev/ffmpeg/builds/ffmpeg-release-essentials.zip) and run this in PowerShell from the repository root.

```powershell
.\build.ps1 -FFmpegZip "$HOME\Downloads\ffmpeg-release-essentials.zip"
```

The script builds the locked Cargo release, refreshes the portable files in `dist`, and creates `dist\Quick-EdiTS-<version>-x64-Setup.exe` using the Cargo package version. The installer includes both FFmpeg tools and their license and build notes. Close the editor before reinstalling or uninstalling.

Omit `-FFmpegZip` to use `.tools\ffmpeg.zip`. If NSIS is outside the default installation folder and PATH, pass `-MakeNSIS` with the path to `makensis.exe`.

### Application only

With stable Rust and Cargo, run cargo build --release. Install FFmpeg 8 or newer with libx264 and ffprobe on PATH or beside the executable. The Windows bundle uses the Gyan FFmpeg essentials build. See the included FFmpeg license and build notes in dist.

Run cargo test --release for unit tests. With FFmpeg and ffprobe on PATH, run cargo test --release -- --include-ignored --skip replace_after_broadcast_seek for generated transport stream tests. To include the seek regression test, set QUICK_EDITS_TS_SAMPLE to a single-program MPEG-2 TS recording with at least 60 seconds in its first 128 MiB and omit the skip option. The test edits a disposable excerpt.
