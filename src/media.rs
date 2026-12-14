use crate::progress::{Progress, Stage};
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::SystemTime,
};
pub type Result<T> = std::result::Result<T, String>;
pub type Span = (u64, u64);

pub fn clock(ms: u64) -> String {
    format!(
        "{:02}:{:02}:{:02}.{:03}",
        ms / 3600000,
        ms / 60000 % 60,
        ms / 1000 % 60,
        ms % 1000
    )
}
pub fn parse(s: &str) -> Option<u64> {
    let mut pieces = s.trim().rsplit(':');
    let sec = pieces.next()?.parse::<f64>().ok()?;
    let min = pieces.next().unwrap_or("0").parse::<u32>().ok()?;
    let hour = pieces.next().unwrap_or("0").parse::<u32>().ok()?;
    if pieces.next().is_some()
        || !sec.is_finite()
        || sec < 0.
        || (s.contains(':') && sec >= 60.)
        || (s.matches(':').count() == 2 && min >= 60)
    {
        return None;
    }
    Some(((hour as f64 * 3600. + min as f64 * 60. + sec) * 1000.).round() as u64)
}
pub fn keep(len: u64, cuts: &[Span]) -> Vec<Span> {
    let mut sorted = cuts.to_vec();
    sorted.sort_unstable();
    let mut out = vec![];
    let mut pos = 0;
    for (a, b) in sorted {
        if pos < a {
            out.push((pos, a))
        }
        pos = pos.max(b);
    }
    if pos < len {
        out.push((pos, len))
    }
    out
}
pub fn duration(v: &[Span]) -> u64 {
    v.iter().map(|(a, b)| b - a).sum()
}

fn tool(name: &str) -> Command {
    let binary = std::env::current_exe()
        .unwrap()
        .with_file_name(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    let mut cmd = if binary.is_file() {
        Command::new(binary)
    } else {
        Command::new(name)
    };
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    cmd.args(["-v", "error"]);
    cmd
}
fn run(cmd: &mut Command) -> Result<Vec<u8>> {
    let out = cmd.output().map_err(|e| {
        format!(
            "Cannot run {:?} ({e}). Install FFmpeg and ffprobe.",
            cmd.get_program()
        )
    })?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr)
            .chars()
            .take(700)
            .collect());
    }
    Ok(out.stdout)
}
#[derive(Clone, Debug)]
pub struct Source {
    pub path: PathBuf,
    pub len: u64,
    pub info: String,
    field_order: String,
    mux: String,
    pub audio: Vec<AudioTrack>,
    stamp: (u64, SystemTime),
    pub extra: bool,
}
#[derive(Clone, Debug)]
pub struct AudioTrack {
    codec: String,
    pub label: String,
}
fn stamp(p: &Path) -> Result<(u64, SystemTime)> {
    let m = fs::metadata(p).map_err(|e| e.to_string())?;
    Ok((m.len(), m.modified().map_err(|e| e.to_string())?))
}
pub fn probe(path: PathBuf) -> Result<Source> {
    probe_with(path, None)
}
fn probe_with(path: PathBuf, progress: Option<&Progress>) -> Result<Source> {
    let stamp = stamp(&path)?;
    let mut command = tool("ffprobe");
    command
        .args([
            "-show_entries",
            "format=duration,format_name:stream=codec_type,codec_name,width,height,field_order,channel_layout,channels:stream_tags=language",
            "-of",
            "json",
            "-i",
        ])
        .arg(&path);
    let bytes = match progress {
        Some(p) => p.run(&mut command)?,
        None => run(&mut command)?,
    };
    let data: Value = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
    let streams = data["streams"].as_array().ok_or("Missing streams")?;
    let video = streams
        .iter()
        .find(|v| v["codec_type"] == "video")
        .ok_or("No video found")?;
    let audio: Vec<_> = streams
        .iter()
        .filter(|v| v["codec_type"] == "audio")
        .enumerate()
        .map(|(i, v)| {
            let codec = v["codec_name"].as_str().unwrap_or("unknown").to_owned();
            let mut label = format!("Track {}", i + 1);
            if let Some(lang) = v["tags"]["language"].as_str().filter(|l| *l != "und") {
                label.push_str(&format!(" · {lang}"));
            }
            label.push_str(&format!(" · {}", codec.to_ascii_uppercase()));
            if let Some(layout) = v["channel_layout"].as_str() {
                label.push_str(&format!(" · {layout}"));
            } else if let Some(n) = v["channels"].as_u64() {
                label.push_str(&format!(" · {n} ch"));
            }
            AudioTrack { codec, label }
        })
        .collect();
    let len = parse(data["format"]["duration"].as_str().unwrap_or(""))
        .filter(|n| *n > 0)
        .ok_or("Cannot determine recording duration")?;
    let mux = data["format"]["format_name"]
        .as_str()
        .unwrap_or("")
        .to_owned();
    let info = format!(
        "{} × {}    /    {}    /    {} audio track(s)",
        video["width"],
        video["height"],
        video["codec_name"].as_str().unwrap_or("video"),
        audio.len()
    );
    let extra = streams.len() != 1 + audio.len();
    Ok(Source {
        path,
        len,
        info,
        field_order: video["field_order"].as_str().unwrap_or("unknown").into(),
        mux,
        audio,
        stamp,
        extra,
    })
}
pub fn open(path: PathBuf) -> Result<Source> {
    let src = probe(path)?;
    if !matches!(src.mux.as_str(), "mpegts" | "mpeg") || !src.info.contains("mpeg2video") {
        return Err("Choose an MPEG-2 transport or program stream.".into());
    }
    Ok(src)
}

// Seeking directly into an MPEG-TS GOP can skip frames until the next I-frame.
fn preroll(start: u64) -> u64 {
    start.saturating_sub(3000)
}
const FIT: &str = "scale=960:540:force_original_aspect_ratio=decrease:reset_sar=1,pad=960:540:(ow-iw)/2:(oh-ih)/2";
pub const FRAME_BYTES: usize = 960 * 540 * 3;
pub const FRAME_MS: u64 = 40;

fn preview_command(src: &Source, seek: u64, end: Option<u64>) -> Command {
    let mut command = tool("ffmpeg");
    let base = preroll(seek);
    command.arg("-nostdin");
    if base > 0 {
        command.args(["-ss", &clock(base)]);
    }
    command.arg("-i").arg(&src.path).args(["-map", "0:v:0"]);
    if let Some(end) = end {
        // Trim before resampling so a frame from a removal cannot fill a gap.
        let filter = format!(
            "trim=start={}:end={},setpts=PTS-STARTPTS,fps={}:round=up,{FIT}",
            (seek - base) as f64 / 1000.,
            (end - base) as f64 / 1000.,
            1000 / FRAME_MS
        );
        command.args(["-vf", &filter]);
    } else {
        command.args(["-ss", &clock(seek - base), "-frames:v", "1", "-vf", FIT]);
    }
    command.args(["-pix_fmt", "rgb24", "-f", "rawvideo", "pipe:1"]);
    command
}

pub fn play_span(src: &Source, start: u64, end: u64) -> Result<std::process::Child> {
    pipe_preview(preview_command(src, start, Some(end)))
}

#[cfg(windows)]
pub fn audio_span(src: &Source, track: usize, start: u64, end: u64) -> Result<std::process::Child> {
    let mut cmd = tool("ffmpeg");
    let base = preroll(start);
    if base > 0 {
        cmd.args(["-ss", &clock(base)]);
    }
    // Preserve the track's timestamp offset and fill gaps on the preview clock.
    let filter = format!(
        "atrim=start={}:end={},asetpts=PTS-{}/TB,aresample=48000:async=1:first_pts=0,apad=whole_len={}",
        (start-base) as f64/1000., (end-base) as f64/1000.,
        (start-base) as f64/1000., (end-start)*48
    );
    cmd.arg("-nostdin").arg("-i").arg(&src.path).args([
        "-map",
        &format!("0:a:{track}"),
        "-af",
        &filter,
        "-t",
        &clock(end - start),
        "-ac",
        "2",
        "-ar",
        "48000",
        "-f",
        "s16le",
        "pipe:1",
    ]);
    pipe_preview(cmd)
}

fn pipe_preview(mut command: Command) -> Result<std::process::Child> {
    use std::process::Stdio;
    command
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("Cannot start playback. {e}"))
}

pub fn preview(src: &Source, pos: u64) -> Result<Vec<u8>> {
    let seek = pos.min(src.len.saturating_sub(100));
    let data = run(&mut preview_command(src, seek, None))?;
    if data.len() != FRAME_BYTES {
        return Err("Frame unavailable here. Try seeking earlier.".into());
    }
    Ok(data)
}
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Format {
    Original,
    Mp4,
    Mkv,
}
impl Format {
    pub fn label(self) -> &'static str {
        match self {
            Self::Original => "Same as source",
            Self::Mp4 => "MP4 · H.264 / AAC",
            Self::Mkv => "MKV · H.264 / AAC",
        }
    }
    pub fn ext(self, src: &Source) -> String {
        match self {
            Self::Mp4 => "mp4",
            Self::Mkv => "mkv",
            Self::Original => src
                .path
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or(if src.mux == "mpegts" { "ts" } else { "mpg" }),
        }
        .into()
    }
}
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum ScanMode {
    Off,
    Preserve,
    Auto,
    Force,
}

#[derive(Clone, Copy, Debug)]
pub struct ScanSettings {
    pub mode: ScanMode,
    pub smooth: bool,
}
impl ScanSettings {
    pub fn for_format(fmt: Format) -> Self {
        Self {
            mode: if fmt == Format::Original {
                ScanMode::Preserve
            } else {
                ScanMode::Auto
            },
            smooth: true,
        }
    }
    fn apply(self, cmd: &mut Command, src: &Source, fmt: Format, spans: &[Span]) -> Result<()> {
        let cuts = filters(spans, false);
        let chain = match self.mode {
            ScanMode::Off => cuts,
            ScanMode::Preserve => {
                if fmt != Format::Original {
                    return Err("Preserve requires MPEG-2 output.".into());
                }
                if matches!(src.field_order.as_str(), "tt" | "bb" | "tb" | "bt") {
                    cmd.args(["-flags:v", "+ilme+ildct"]);
                }
                cuts
            }
            ScanMode::Auto | ScanMode::Force => {
                let mode = if self.smooth {
                    "send_field"
                } else {
                    "send_frame"
                };
                let deint = if self.mode == ScanMode::Auto {
                    "interlaced"
                } else {
                    "all"
                };
                // Avoid duplicating progressive frames in mixed footage.
                if self.smooth && self.mode == ScanMode::Auto {
                    cmd.args(["-fps_mode:v", "vfr"]);
                }
                // Keep temporal neighbors on the same side of each cut.
                format!("bwdif=mode={mode}:parity=auto:deint={deint},{cuts}")
            }
        };
        cmd.args(["-vf", &chain]);
        Ok(())
    }
}

// Keep timestamps relative to the first retained interval, collapsing each gap.
fn filters(spans: &[Span], audio: bool) -> String {
    let prefix = if audio { "a" } else { "" };
    let start = spans[0].0;
    let mut select = vec![];
    let base = preroll(start);
    let mut pts = format!("PTS-{}/TB", (start - base) as f64 / 1000.);
    let mut last = start;
    for &(a, b) in spans {
        let t = |v: u64| (v - base) as f64 / 1000.;
        select.push(format!("gte(t,{})*lt(t,{})", t(a), t(b)));
        if a > last {
            pts.push_str(&format!(
                "-gte(T,{})*{}/TB",
                t(a),
                (a - last) as f64 / 1000.
            ));
        }
        last = b;
    }
    format!(
        "{prefix}select='{}',{prefix}setpts='{pts}'",
        select.join("+")
    )
}
#[cfg(windows)]
fn file_id(path: &Path) -> std::io::Result<(u64, u64)> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION,
    };
    let file = fs::File::open(path)?;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // The file owns the handle for the duration of the call.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok((
        info.dwVolumeSerialNumber as u64,
        (info.nFileIndexHigh as u64) << 32 | info.nFileIndexLow as u64,
    ))
}
#[cfg(unix)]
fn file_id(path: &Path) -> std::io::Result<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    let m = fs::metadata(path)?;
    Ok((m.dev(), m.ino()))
}

#[derive(PartialEq, Debug)]
pub struct CopyTarget {
    path: PathBuf,
    existing: Option<((u64, u64), u64, SystemTime)>,
}
impl CopyTarget {
    pub fn inspect(source: &Path, path: PathBuf) -> Result<Self> {
        let existing = match fs::symlink_metadata(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.to_string()),
            Ok(m) if !m.is_file() => return Err("Choose a regular file for the copy.".into()),
            Ok(m) => {
                let id = file_id(&path).map_err(|e| e.to_string())?;
                if id == file_id(source).map_err(|e| e.to_string())? {
                    return Err("Export copy cannot overwrite the original. Choose another file or use Replace original.".into());
                }
                Some((id, m.len(), m.modified().map_err(|e| e.to_string())?))
            }
        };
        Ok(Self { path, existing })
    }
    pub fn exists(&self) -> bool {
        self.existing.is_some()
    }
    fn check(&self, source: &Path) -> Result<()> {
        if Self::inspect(source, self.path.clone())? != *self {
            return Err("The destination changed. Export again to confirm the new file.".into());
        }
        Ok(())
    }
}
#[cfg(test)]
fn export(src: &Source, spans: &[Span], fmt: Format, copy: Option<&Path>) -> Result<PathBuf> {
    let target = copy
        .map(|p| CopyTarget::inspect(&src.path, p.to_owned()))
        .transpose()?;
    export_with(
        src,
        spans,
        fmt,
        target.as_ref(),
        None,
        ScanSettings::for_format(fmt),
        &Progress::new(duration(spans)),
    )
}
pub fn export_with(
    src: &Source,
    spans: &[Span],
    fmt: Format,
    copy: Option<&CopyTarget>,
    audio_track: Option<usize>,
    scan: ScanSettings,
    progress: &Progress,
) -> Result<PathBuf> {
    let (audio_map, expected_audio) = match audio_track {
        Some(i) if copy.is_some() && i < src.audio.len() => (format!("0:a:{i}"), &src.audio[i..=i]),
        Some(_) => return Err("Invalid audio track for this export.".into()),
        None => ("0:a?".to_owned(), src.audio.as_slice()),
    };
    let dest = copy.map_or(&src.path, |target| &target.path);
    if spans.is_empty()
        || spans.iter().any(|&(a, b)| a >= b || b > src.len)
        || spans.windows(2).any(|w| w[0].1 > w[1].0)
    {
        return Err("Invalid edit range".into());
    }
    if let Some(target) = copy {
        target.check(&src.path)?;
    }
    if copy.is_none()
        && (src.extra
            || fmt != Format::Original
            || fs::symlink_metadata(dest)
                .map_err(|e| e.to_string())?
                .is_symlink())
    {
        return Err("Use a copy for sources with extra streams or symbolic links.".into());
    }
    if stamp(&src.path)? != src.stamp {
        return Err("Recording changed. Reopen it before exporting.".into());
    }
    let temp = tempfile::Builder::new()
        .prefix(".quick-edit-")
        .tempfile_in(dest.parent().unwrap())
        .map_err(|e| e.to_string())?
        .into_temp_path();
    let mut cmd = tool("ffmpeg");
    let start = preroll(spans[0].0);
    if start > 0 {
        cmd.args(["-ss", &clock(start)]);
    }
    // Broadcast seeks can land in partial AC-3 packets. Apply strict
    // decoding to the completed replacement, never to the source preroll.
    cmd.args([
        "-nostdin",
        "-progress",
        "pipe:1",
        "-nostats",
        "-y",
        "-t",
        &clock(spans.last().unwrap().1 - start),
        "-i",
    ])
    .arg(&src.path)
    .args(["-map", "0:v:0", "-map", &audio_map]);
    scan.apply(&mut cmd, src, fmt, spans)?;
    if !src.audio.is_empty() {
        cmd.args(["-af", &filters(spans, true)]);
    }
    let mux = match fmt {
        Format::Original => {
            cmd.args(["-c:v", "mpeg2video", "-q:v", "3", "-g", "15"]);
            for (i, track) in expected_audio.iter().enumerate() {
                let c = &track.codec;
                if !matches!(c.as_str(), "mp2" | "ac3" | "aac" | "eac3" | "mp3") {
                    return Err(format!(
                        "Unsupported original audio codec {c}. Select MP4 or MKV."
                    ));
                }
                cmd.arg(format!("-c:a:{i}")).arg(c);
            }
            src.mux.as_str()
        }
        _ => {
            cmd.args([
                "-c:v", "libx264", "-preset", "veryfast", "-crf", "19", "-c:a", "aac", "-b:a",
                "192k",
            ]);
            if fmt == Format::Mp4 {
                cmd.args(["-movflags", "+faststart"]);
                "mp4"
            } else {
                "matroska"
            }
        }
    };
    progress.run(cmd.args(["-f", mux]).arg(&temp))?;
    progress.advance(Stage::Verifying)?;
    let check = probe_with(temp.to_path_buf(), Some(progress))?;
    if check.len.abs_diff(duration(spans)) > 500
        || check.audio.len() != expected_audio.len()
        || (fmt == Format::Original
            && (check.mux != src.mux
                || check
                    .audio
                    .iter()
                    .zip(expected_audio)
                    .any(|(a, b)| a.codec != b.codec)))
    {
        return Err("Output duration or streams failed verification. Source unchanged.".into());
    }
    if let Some(target) = copy {
        target.check(&src.path)?;
        progress.advance(Stage::Saving)?;
        if target.exists() {
            temp.persist(dest)
        } else {
            temp.persist_noclobber(dest)
        }
    } else {
        progress.advance(Stage::Checking)?;
        progress
            .run(
                tool("ffmpeg")
                    .args([
                        "-nostdin",
                        "-xerror",
                        "-progress",
                        "pipe:1",
                        "-nostats",
                        "-i",
                    ])
                    .arg(&temp)
                    .args(["-map", "0:v:0", "-map", "0:a?", "-f", "null", "-"]),
            )
            .map_err(|e| format!("Output failed the playback check. Original unchanged. {e}"))?;
        if stamp(dest)? != src.stamp {
            return Err("Source changed during export. Replacement cancelled.".into());
        }
        progress.advance(Stage::Saving)?;
        temp.persist(dest)
    }
    .map_err(|e| e.to_string())?;
    Ok(dest.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "requires QUICK_EDITS_TS_SAMPLE pointing to a 60+ second OTA recording"]
    fn replace_after_broadcast_seek() {
        use std::io::Read;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sample.ts");
        let input = fs::File::open(std::env::var_os("QUICK_EDITS_TS_SAMPLE").unwrap()).unwrap();
        // Only replace a disposable excerpt, never the supplied recording.
        std::io::copy(
            &mut input.take(128 * 1024 * 1024),
            &mut fs::File::create(&path).unwrap(),
        )
        .unwrap();
        let src = open(path.clone()).unwrap();
        let spans = [(49200, 52700), (54400, 59000)];
        let progress = Progress::new(duration(&spans));
        export_with(
            &src,
            &spans,
            Format::Original,
            None,
            None,
            ScanSettings::for_format(Format::Original),
            &progress,
        )
        .unwrap();
        let out = open(path).unwrap();
        assert!(src
            .audio
            .iter()
            .map(|a| &a.codec)
            .eq(out.audio.iter().map(|a| &a.codec)));
        assert!(out.len.abs_diff(8100) < 150);
        assert!(progress.encoded() > 7500);
    }
    #[test]
    #[ignore = "requires ffmpeg and ffprobe"]
    fn cancel_running_export() {
        use std::{thread, time::Duration};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("original.ts");
        run(tool("ffmpeg")
            .args([
                "-f",
                "lavfi",
                "-i",
                "color=s=1280x720:r=30:d=45",
                "-c:v",
                "mpeg2video",
            ])
            .arg(&path))
        .unwrap();
        let original = fs::read(&path).unwrap();
        let src = open(path.clone()).unwrap();
        let copy = dir.path().join("copy.ts");
        let target = CopyTarget::inspect(&path, copy.clone()).unwrap();
        for dest in [Some(&target), None] {
            let p = Progress::new(src.len);
            thread::scope(|scope| {
                let worker = scope.spawn(|| {
                    export_with(
                        &src,
                        &[(0, src.len)],
                        Format::Original,
                        dest,
                        None,
                        ScanSettings::for_format(Format::Original),
                        &p,
                    )
                });
                while p.encoded() == 0
                    && !worker.is_finished()
                    && p.started.elapsed() < Duration::from_secs(10)
                {
                    thread::sleep(Duration::from_millis(10));
                }
                assert!(p.encoded() > 0 && p.encoded() < src.len);
                assert!(!p.confirm_cancel(|| false));
                assert!(p.confirm_cancel(|| true));
                assert_eq!(worker.join().unwrap().unwrap_err(), "Export cancelled");
            });
            assert_eq!(fs::read(&path).unwrap(), original);
            assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
        }
    }
    #[test]
    fn protect_copy_destination() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source.ts");
        let copy = dir.path().join("copy.ts");
        fs::write(&source, b"original").unwrap();
        let new = CopyTarget::inspect(&source, copy.clone()).unwrap();
        fs::write(&copy, b"old").unwrap();
        assert!(new.check(&source).is_err());
        let existing = CopyTarget::inspect(&source, copy.clone()).unwrap();
        fs::write(&copy, b"changed").unwrap();
        assert!(existing.check(&source).is_err());
        let alias = dir.path().join("alias.ts");
        fs::hard_link(&source, &alias).unwrap();
        assert!(CopyTarget::inspect(&source, alias).is_err());
    }
    #[test]
    fn times() {
        assert_eq!(parse(&clock(87654321)), Some(87654321));
        assert_eq!(parse("02:60"), None);
        assert_eq!(parse("5.25"), Some(5250));
    }
    #[test]
    fn ranges() {
        assert_eq!(
            keep(20, &[(7, 10), (0, 3), (9, 12), (12, 13), (15, 20)]),
            vec![(3, 7), (13, 15)]
        );
        assert!(keep(20, &[(0, 20)]).is_empty());
    }
    #[test]
    #[ignore = "requires ffmpeg and ffprobe"]
    fn select_audio_for_all_copy_formats() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bilingual.ts");
        run(tool("ffmpeg")
            .args([
                "-f",
                "lavfi",
                "-i",
                "color=s=160x120:d=3",
                "-f",
                "lavfi",
                "-i",
                "sine=d=3:r=48000",
                "-f",
                "lavfi",
                "-i",
                "sine=f=880:d=3:r=48000",
                "-map",
                "0:v",
                "-map",
                "1:a",
                "-map",
                "2:a",
                "-metadata:s:a:0",
                "language=eng",
                "-metadata:s:a:1",
                "language=spa",
                "-c:v",
                "mpeg2video",
                "-c:a:0",
                "mp2",
                "-c:a:1",
                "ac3",
            ])
            .arg(&path))
        .unwrap();
        let src = open(path).unwrap();
        assert!(src.audio[1].label.contains("spa"));
        #[cfg(windows)]
        for (track, hz) in [(0, 440), (1, 880)] {
            let out = audio_span(&src, track, 501, 1001)
                .unwrap()
                .wait_with_output()
                .unwrap();
            assert!(out.status.success());
            assert_eq!(out.stdout.len(), 500 * 192);
            let samples = out
                .stdout
                .chunks_exact(4)
                .map(|b| i16::from_le_bytes([b[0], b[1]]))
                .collect::<Vec<_>>();
            let crossings = samples.windows(2).filter(|s| s[0] < 0 && s[1] >= 0).count();
            assert!(
                (crossings * 2).abs_diff(hz) < 10,
                "track {track}: {crossings} crossings"
            );
        }
        let spans = [(0, 900), (1500, 2400)];
        for fmt in [Format::Original, Format::Mp4, Format::Mkv] {
            let dest = dir.path().join(format!("single.{}", fmt.ext(&src)));
            let target = CopyTarget::inspect(&src.path, dest.clone()).unwrap();
            let save = |track| {
                export_with(
                    &src,
                    &spans,
                    fmt,
                    Some(&target),
                    Some(track),
                    ScanSettings::for_format(fmt),
                    &Progress::new(duration(&spans)),
                )
            };
            assert!(save(2).is_err());
            save(1).unwrap();
            let out = probe(dest).unwrap();
            assert_eq!(out.audio.len(), 1);
            assert!(out.audio[0].label.contains("spa"));
            assert_eq!(
                out.audio[0].codec,
                if fmt == Format::Original {
                    "ac3"
                } else {
                    "aac"
                }
            );
            let all = dir.path().join(format!("all.{}", fmt.ext(&src)));
            export(&src, &spans, fmt, Some(&all)).unwrap();
            assert_eq!(probe(all).unwrap().audio.len(), 2);
        }
    }
    #[test]
    #[ignore = "requires ffmpeg and ffprobe"]
    fn interlacing_exports() {
        use ScanMode::*;
        let dir = tempfile::tempdir().unwrap();
        let spans = [(0, 400), (800, 1600)];
        for (order, filter) in [
            ("bb", "interleave_bottom"),
            ("tt", "interleave_top"),
            ("progressive", ""),
        ] {
            let input = dir.path().join(format!("{order}.ts"));
            let mut cmd = tool("ffmpeg");
            cmd.args(["-f", "lavfi", "-i", "testsrc2=s=320x240:r=50:d=2"]);
            if filter.is_empty() {
                cmd.args(["-vf", "fps=25"]);
            } else {
                cmd.args([
                    "-vf",
                    &format!("tinterlace={filter}"),
                    "-flags:v",
                    "+ilme+ildct",
                ]);
            }
            run(cmd.args(["-c:v", "mpeg2video"]).arg(&input)).unwrap();
            let src = open(input.clone()).unwrap();
            assert_eq!(src.field_order, order);
            for (fmt, mode, smooth, count) in [
                (
                    Format::Original,
                    Auto,
                    true,
                    if filter.is_empty() { 30 } else { 60 },
                ),
                (
                    Format::Mp4,
                    Auto,
                    true,
                    if filter.is_empty() { 30 } else { 60 },
                ),
                (Format::Mkv, Auto, false, 30),
                (Format::Original, Force, true, 60),
                (Format::Original, Off, false, 30),
                (Format::Original, Preserve, false, 30),
            ] {
                let output = dir
                    .path()
                    .join(format!("{order}-{mode:?}.{}", fmt.ext(&src)));
                let copy = if mode == Preserve {
                    None
                } else {
                    Some(CopyTarget::inspect(&input, output).unwrap())
                };
                let saved = export_with(
                    &src,
                    &spans,
                    fmt,
                    copy.as_ref(),
                    None,
                    ScanSettings { mode, smooth },
                    &Progress::new(duration(&spans)),
                )
                .unwrap();
                assert_eq!(
                    probe(saved.clone()).unwrap().field_order,
                    if mode == Preserve {
                        order
                    } else {
                        "progressive"
                    }
                );
                let bytes = run(tool("ffprobe")
                    .args([
                        "-count_frames",
                        "-show_entries",
                        "stream=nb_read_frames",
                        "-of",
                        "json",
                        "-i",
                    ])
                    .arg(saved))
                .unwrap();
                let data: Value = serde_json::from_slice(&bytes).unwrap();
                assert_eq!(
                    data["streams"][0]["nb_read_frames"],
                    count.to_string(),
                    "{order} {fmt:?} {mode:?}"
                );
            }
        }
    }

    #[test]
    #[ignore = "requires ffmpeg and ffprobe"]
    fn playback_skips_cut_and_stops() {
        check_playback(None);
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "requires Windows audio device, ffmpeg and ffprobe"]
    fn playback_with_audio_device() {
        check_playback(Some(0));
    }

    fn check_playback(track: Option<usize>) {
        use crate::player::{Player, Tick};
        use std::time::{Duration, Instant};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("preview.ts");
        run(tool("ffmpeg").args(["-f","lavfi","-i",
            "color=red:s=320x180:d=2[r];color=green:s=320x180:d=3[g];color=blue:s=320x180:d=2[b];[r][g][b]concat=n=3",
            "-f","lavfi","-i","anullsrc=r=48000:d=7","-c:a","ac3","-c:v","mpeg2video"]).arg(&path)).unwrap();
        let src = open(path).unwrap();
        let ctx = eframe::egui::Context::default();
        let mut player =
            Player::start(&ctx, &src, vec![(1000, 1200), (5500, 5700)], 0, track).unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut seen = vec![];
        loop {
            assert!(Instant::now() < deadline);
            match player.tick(&ctx, &src).unwrap() {
                Tick::Waiting => std::thread::sleep(Duration::from_millis(5)),
                Tick::Frame(pos, rgb) => {
                    let channel = if pos < 1200 { 0 } else { 2 };
                    assert!(rgb[FRAME_BYTES / 2 + 480 * 3 + channel] > 200);
                    seen.push(pos);
                }
                Tick::Finished(end) => {
                    assert_eq!(end, 5700);
                    break;
                }
            }
        }
        assert_eq!(
            seen,
            [1000, 1040, 1080, 1120, 1160, 5500, 5540, 5580, 5620, 5660]
        );
    }

    #[test]
    #[ignore = "requires ffmpeg and ffprobe"]
    fn roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sample file.ts");
        run(tool("ffmpeg")
            .args([
                "-f",
                "lavfi",
                "-i",
                "testsrc2=s=320x240:r=30000/1001:d=8",
                "-f",
                "lavfi",
                "-i",
                "sine=d=8:r=48000",
                "-c:v",
                "mpeg2video",
                "-c:a",
                "ac3",
            ])
            .arg(&path))
        .unwrap();
        let s = open(path.clone()).unwrap();
        preview(&s, 3000).unwrap();
        preview(&s, s.len).unwrap();
        let short = dir.path().join("short.ts");
        export(&s, &[(4130, 4380)], Format::Original, Some(&short)).unwrap();
        assert!(probe(short.clone()).unwrap().len.abs_diff(250) < 100);
        export(&s, &[(0, 1800)], Format::Original, Some(&short)).unwrap();
        assert!(probe(short).unwrap().len.abs_diff(1800) < 150);
        let original = fs::read(&path).unwrap();
        assert!(export(&s, &[(0, 900)], Format::Original, Some(&path)).is_err());
        assert!(export(&s, &[], Format::Original, None).is_err());
        for f in [Format::Original, Format::Mp4, Format::Mkv] {
            let p = dir.path().join(format!("copy.{}", f.ext(&s)));
            export(&s, &[(1150, 4300)], f, Some(&p)).unwrap();
            assert!(probe(p).unwrap().len.abs_diff(3150) < 150);
        }
        assert_eq!(fs::read(&path).unwrap(), original);
        export(
            &s,
            &keep(s.len, &[(1000, 2000), (3500, 5100)]),
            Format::Original,
            None,
        )
        .unwrap();
        assert!(open(path).unwrap().len.abs_diff(5400) < 150);
    }
}
