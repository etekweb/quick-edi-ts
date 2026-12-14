#![cfg_attr(windows, windows_subsystem = "windows")]
#[cfg(windows)]
mod audio;
mod media;
mod player;
mod progress;
use eframe::egui::*;
use media::*;
use progress::{Progress, Stage};
use std::{
    path::PathBuf,
    sync::mpsc::{self, Receiver},
    thread,
};
use std::{sync::Arc, time::Duration};

const MINT: Color32 = Color32::from_rgb(92, 225, 192);
const CORAL: Color32 = Color32::from_rgb(255, 138, 112);
const PANEL: Color32 = Color32::from_rgb(31, 37, 48);
const BASE: Color32 = Color32::from_rgb(17, 21, 28);
fn action(ui: &mut Ui, text: &str) -> Response {
    ui.add_sized(
        [ui.available_width(), 36.],
        Button::new(RichText::new(text).strong().color(BASE)).fill(MINT),
    )
}
fn job<T: Send + 'static>(ctx: &Context, f: impl FnOnce() -> T + Send + 'static) -> Receiver<T> {
    let (tx, rx) = mpsc::channel();
    let ctx = ctx.clone();
    thread::spawn(move || {
        let _ = tx.send(f());
        ctx.request_repaint();
    });
    rx
}
enum Event {
    Opened(Result<Source>),
    Saved(Result<PathBuf>, bool),
}
#[derive(Default)]
struct App {
    src: Option<Source>,
    pos: u64,
    player: Option<player::Player>,
    preview_track: Option<usize>,
    limit_playback: bool,
    marks: [String; 2],
    remove: bool,
    cuts: Vec<Span>,
    replace: bool,
    fmt: Option<Format>,
    original_scan: Option<ScanSettings>,
    h264_scan: Option<ScanSettings>,
    audio_track: Option<usize>,
    status: String,
    progress: Option<Arc<Progress>>,
    close_after_cancel: bool,
    busy: Option<Receiver<Event>>,
    loading: Option<Receiver<Result<Vec<u8>>>>,
    requested: Option<u64>,
    frame: Option<TextureHandle>,
    frame_error: String,
}
impl App {
    fn load(&mut self, ctx: &Context, p: PathBuf) {
        self.status = "Reading recording…".into();
        self.busy = Some(job(ctx, move || Event::Opened(open(p))));
    }
    fn pick(&mut self, ctx: &Context) {
        self.player = None;
        if let Some(p) = rfd::FileDialog::new()
            .add_filter(
                "MPEG-2 recordings",
                &["ts", "m2ts", "mts", "mpg", "mpeg", "tp", "trp", "vob"],
            )
            .add_filter("All files", &["*"])
            .pick_file()
        {
            self.load(ctx, p)
        }
    }
    fn poll(&mut self, ctx: &Context) {
        if let Some(event) = self.busy.as_ref().and_then(|r| r.try_recv().ok()) {
            self.busy = None;
            if let Some(progress) = self.progress.take() {
                if progress.stage() == Stage::Cancelling {
                    self.status = "Export cancelled. Your edits are still available.".into();
                    if self.close_after_cancel {
                        ctx.send_viewport_cmd(ViewportCommand::Close);
                    }
                    return;
                }
            }
            match event {
                Event::Opened(Ok(s)) => {
                    *self = Self {
                        marks: [clock(0), clock(s.len)],
                        preview_track: (cfg!(windows) && !s.audio.is_empty()).then_some(0),
                        src: Some(s),
                        status: "Ready".into(),
                        ..Default::default()
                    };
                }
                Event::Saved(Ok(p), true) => {
                    self.src = None;
                    self.load(ctx, p)
                }
                Event::Saved(Ok(p), false) => self.status = format!("Saved {}", p.display()),
                Event::Saved(Err(e), _) | Event::Opened(Err(e)) => {
                    self.status = format!("Error · {e}")
                }
            }
        }
        if let (Some(player), Some(src)) = (&mut self.player, &self.src) {
            use player::Tick;
            match player.tick(ctx, src) {
                Ok(Tick::Waiting) => (),
                Ok(Tick::Frame(pos, rgb)) => {
                    self.pos = pos;
                    self.show_frame(ctx, &rgb);
                    self.requested = Some(pos);
                }
                Ok(Tick::Finished(end)) => {
                    self.pos = end;
                    self.requested = Some(self.pos);
                    self.player = None;
                }
                Err(error) => {
                    self.player = None;
                    self.status = error;
                }
            }
            return;
        }
        if let Some(result) = self.loading.as_ref().and_then(|r| r.try_recv().ok()) {
            self.loading = None;
            match result {
                Ok(rgb) => self.show_frame(ctx, &rgb),
                Err(e) => {
                    self.frame = None;
                    self.frame_error = e
                }
            }
        }
        if let Some(s) = self.src.clone() {
            if self.busy.is_none() && self.loading.is_none() && self.requested != Some(self.pos) {
                let pos = self.pos;
                self.requested = Some(pos);
                self.loading = Some(job(ctx, move || preview(&s, pos)));
            }
        }
    }
    fn show_frame(&mut self, ctx: &Context, rgb: &[u8]) {
        let image = ColorImage::from_rgb([960, 540], rgb);
        if let Some(texture) = &mut self.frame {
            texture.set(image, TextureOptions::LINEAR);
        } else {
            self.frame = Some(ctx.load_texture("preview", image, TextureOptions::LINEAR));
        }
        self.frame_error.clear();
    }
    fn playback_ranges(&self, len: u64) -> Vec<Span> {
        if !self.limit_playback {
            vec![(0, len)]
        } else if self.remove {
            keep(len, &self.cuts)
        } else {
            self.selection(len).into_iter().collect()
        }
    }
    fn seek(&mut self, pos: u64) {
        self.player = None;
        self.pos = pos;
        self.requested = None;
    }
    fn selection(&self, len: u64) -> Option<Span> {
        let a = parse(&self.marks[0])?;
        let b = parse(&self.marks[1])?;
        (a < b && b <= len).then_some((a, b))
    }
    fn save(
        &mut self,
        ctx: &Context,
        s: Source,
        spans: Vec<Span>,
        fmt: Format,
        scan: ScanSettings,
    ) {
        self.player = None;
        let replace = self.replace;
        let audio_track = if replace { None } else { self.audio_track };
        let path = if replace {
            if rfd::MessageDialog::new().set_title("Replace original recording?").set_description(format!("{}\n\nThis permanently replaces the recording with {} of re-encoded video. No backup will be kept.",s.path.display(),clock(duration(&spans)))).set_level(rfd::MessageLevel::Warning).set_buttons(rfd::MessageButtons::YesNo).show()!=rfd::MessageDialogResult::Yes{return}
            None
        } else {
            let ext = fmt.ext(&s);
            let name = format!(
                "{}-{}.{}",
                s.path.file_stem().unwrap_or_default().to_string_lossy(),
                if self.remove { "edited" } else { "clip" },
                ext
            );
            let Some(mut p) = rfd::FileDialog::new()
                .set_directory(s.path.parent().unwrap())
                .set_file_name(name)
                .add_filter(fmt.label(), &[&ext])
                .save_file()
            else {
                return;
            };
            let selected = p.clone();
            p.set_extension(ext);
            let target = match CopyTarget::inspect(&s.path, p.clone()) {
                Ok(target) => target,
                Err(error) => {
                    self.status = error;
                    return;
                }
            };
            // Windows already confirms overwrites for the exact path selected.
            if target.exists()
                && (!cfg!(windows) || selected.as_os_str() != p.as_os_str())
                && rfd::MessageDialog::new()
                    .set_title("Overwrite existing file?")
                    .set_description(format!("Replace {} with the exported copy?", p.display()))
                    .set_level(rfd::MessageLevel::Warning)
                    .set_buttons(rfd::MessageButtons::YesNo)
                    .show()
                    != rfd::MessageDialogResult::Yes
            {
                return;
            }
            Some(target)
        };
        let progress = Arc::new(Progress::new(duration(&spans)));
        self.progress = Some(progress.clone());
        self.busy = Some(job(ctx, move || {
            Event::Saved(
                export_with(&s, &spans, fmt, path.as_ref(), audio_track, scan, &progress),
                replace,
            )
        }));
    }

    fn export_status(&mut self, ui: &mut Ui) {
        let Some(progress) = self.progress.as_ref() else {
            return;
        };
        let ctx = ui.ctx().clone();
        ctx.request_repaint_after(Duration::from_millis(200));
        let stage = progress.stage();
        let elapsed = progress.started.elapsed().as_secs_f64();
        let encoded = progress.encoded();
        let fraction = encoded as f64 / progress.total_ms as f64;
        let time = |seconds: u64| {
            format!(
                "{:02}:{:02}:{:02}",
                seconds / 3600,
                seconds / 60 % 60,
                seconds % 60
            )
        };
        let label = match stage {
            Stage::Encoding => "Encoding",
            Stage::Verifying => "Verifying output…",
            Stage::Checking => "Checking video and audio",
            Stage::Cancelling => "Cancelling…",
            Stage::Saving => "Saving file…",
        };
        let closing = ctx.input(|i| i.viewport().close_requested());
        if closing {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
        }
        let value = if matches!(stage, Stage::Verifying | Stage::Saving) {
            1.
        } else {
            fraction as f32
        };
        let mut cancel = false;
        ui.add_space(5.);
        ui.horizontal(|ui| {
            ui.strong(label);
            ui.colored_label(MINT, format!("{}%", (100. * value).floor() as u32));
            ui.monospace(format!("Elapsed {}", time(elapsed as u64)));
            if stage == Stage::Encoding {
                let eta = if elapsed < 2. || encoded == 0 {
                    "Estimating…".to_owned()
                } else if fraction >= 1. {
                    "Finishing…".into()
                } else {
                    format!(
                        "~{} remaining",
                        time((elapsed * (1. - fraction) / fraction).ceil() as u64)
                    )
                };
                ui.monospace(eta);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                cancel = ui
                    .add_enabled(
                        matches!(stage, Stage::Encoding | Stage::Verifying | Stage::Checking),
                        Button::new(RichText::new("Cancel export…").color(CORAL)),
                    )
                    .clicked();
            });
        });
        ui.add(ProgressBar::new(value).fill(MINT).desired_height(10.));
        if stage == Stage::Encoding {
            ui.weak(format!(
                "{} of {} encoded · Progress may pause while reading removed segments.",
                clock(encoded),
                clock(progress.total_ms)
            ));
        }
        if stage == Stage::Checking {
            ui.weak("Checking the entire edited recording before replacing the original.");
        }
        ui.add_space(5.);
        if cancel || closing {
            let confirmed=progress.confirm_cancel(||{
                rfd::MessageDialog::new()
                .set_title(if closing{"Cancel export and exit?"}else{"Cancel export?"})
                .set_description(if closing{"Discard the unfinished export and close the editor? Your edits will be lost. The original recording will stay unchanged."}else{"Discard the unfinished export? Your original recording and edit selections will stay unchanged."})
                .set_level(rfd::MessageLevel::Warning)
                .set_buttons(rfd::MessageButtons::YesNo)
                .show()==rfd::MessageDialogResult::Yes
            });
            self.close_after_cancel |= closing && confirmed;
            ctx.request_repaint();
        }
    }
    fn mode_tabs(&mut self, ui: &mut Ui) {
        let (strip, _) = ui.allocate_exact_size(vec2(ui.available_width(), 45.), Sense::hover());
        let rail = strip.expand2(vec2(16., 0.));
        let edge = Color32::from_rgb(75, 87, 104);
        let corners = CornerRadius {
            nw: 7,
            ne: 7,
            sw: 0,
            se: 0,
        };
        let painter = ui.painter();
        painter.rect_filled(rail, 0., BASE);
        painter.hline(rail.x_range(), rail.bottom(), (1., edge));

        const TAB_GAP: f32 = 6.;
        let split = strip.left() + (strip.width() * 0.4).round();
        let selected = self.remove;
        for (remove, label, accent, hint) in [
            (false, "Get clip", MINT, "Keep only the selected range"),
            (
                true,
                "Remove segments",
                CORAL,
                "Keep everything except the added ranges",
            ),
        ] {
            let active = selected == remove;
            let mut tab = strip;
            if remove {
                tab.min.x = split + TAB_GAP / 2.;
            } else {
                tab.max.x = split - TAB_GAP / 2.;
            }
            tab.min.y += if active { 3. } else { 9. };
            let response = ui
                .interact(tab, ui.id().with(("mode", remove)), Sense::click())
                .on_hover_cursor(CursorIcon::PointingHand)
                .on_hover_text(hint);
            response.widget_info(|| {
                WidgetInfo::selected(WidgetType::SelectableLabel, ui.is_enabled(), active, label)
            });
            let highlighted = response.hovered() || response.has_focus();
            if active {
                // Leave the bottom edge open so the tab joins the panel.
                painter.rect_filled(tab, corners, accent);
                const BORDER: u8 = 2;
                let mut body = tab.shrink(f32::from(BORDER));
                body.max.y = tab.bottom() + 1.;
                let inner = CornerRadius {
                    nw: corners.nw - BORDER,
                    ne: corners.ne - BORDER,
                    ..corners
                };
                painter.rect_filled(body, inner, PANEL);
            } else {
                tab.max.y -= 1.;
                painter.rect_filled(
                    tab,
                    corners,
                    if highlighted {
                        edge
                    } else {
                        Color32::from_rgb(39, 46, 59)
                    },
                );
            }
            let color = if active {
                accent
            } else if highlighted {
                Color32::WHITE
            } else {
                Color32::from_gray(193)
            };
            painter.text(
                tab.center(),
                Align2::CENTER_CENTER,
                label,
                FontId::proportional(15.),
                color,
            );
            if response.has_focus() {
                painter.rect_stroke(tab.shrink(4.), 3., (1., Color32::WHITE), StrokeKind::Inside);
            }
            if response.clicked() {
                self.remove = remove;
            }
        }
        ui.add_space(4.);
    }
    fn controls(&mut self, ui: &mut Ui, s: &Source) {
        ui.label("Set from the playhead or type a time.");
        for (i, label) in ["Set start", "Set end"].iter().enumerate() {
            ui.horizontal(|ui| {
                if ui.add_sized([90., 30.], Button::new(*label)).clicked() {
                    self.marks[i] = clock(self.pos)
                }
                ui.add(
                    TextEdit::singleline(&mut self.marks[i])
                        .font(TextStyle::Monospace)
                        .desired_width(128.),
                );
                if ui.button("Go").clicked() {
                    if let Some(t) = parse(&self.marks[i]) {
                        self.seek(t.min(s.len))
                    }
                }
            });
        }
        let mark = self.selection(s.len);
        if mark.is_none() {
            ui.colored_label(CORAL, "Enter a start before the end, within the recording.");
        }
        let spans = if self.remove {
            if ui
                .add_enabled(mark.is_some(), Button::new("+  Add removal"))
                .clicked()
            {
                self.cuts.push(mark.unwrap());
                self.cuts.sort_unstable();
            }
            let mut del = None;
            let mut selected = None;
            ScrollArea::vertical()
                .id_salt("cuts")
                .max_height(110.)
                .show(ui, |ui| {
                    for (i, &(a, b)) in self.cuts.iter().enumerate() {
                        ui.horizontal(|ui| {
                            if ui.small_button("×").on_hover_text("Undo removal").clicked() {
                                del = Some(i)
                            }
                            if ui.link(format!("{} – {}", clock(a), clock(b))).clicked() {
                                selected = Some((a, b));
                            }
                        });
                    }
                });
            if let Some((a, b)) = selected {
                self.seek(a);
                self.marks = [clock(a), clock(b)];
            }
            if let Some(i) = del {
                self.cuts.remove(i);
            }
            if self.cuts.is_empty() {
                ui.weak("Only added ranges will be removed.");
                vec![]
            } else {
                let kept = keep(s.len, &self.cuts);
                if kept.is_empty() {
                    ui.colored_label(CORAL, "Nothing left to export.");
                }
                kept
            }
        } else {
            mark.into_iter().collect()
        };
        ui.add_space(8.);
        ui.separator();
        ui.heading("Export");
        ui.horizontal(|ui| {
            ui.radio_value(&mut self.replace, false, "Save a copy");
            ui.add_enabled_ui(!s.extra, |ui| {
                ui.radio_value(&mut self.replace, true, "Replace original");
            });
        });
        let fmt = if self.replace {
            ui.colored_label(CORAL, "Permanent after confirmation.");
            Format::Original
        } else {
            let choice = self.fmt.get_or_insert(Format::Original);
            ComboBox::from_id_salt("format")
                .width(ui.available_width())
                .selected_text(choice.label())
                .show_ui(ui, |ui| {
                    for f in [Format::Original, Format::Mp4, Format::Mkv] {
                        ui.selectable_value(choice, f, f.label());
                    }
                });
            *choice
        };
        let scan = if fmt == Format::Original {
            &mut self.original_scan
        } else {
            &mut self.h264_scan
        }
        .get_or_insert_with(|| ScanSettings::for_format(fmt));
        ui.label("Interlacing");
        ui.horizontal(|ui| {
            if fmt == Format::Original {
                ui.radio_value(&mut scan.mode, ScanMode::Preserve, "Preserve")
                    .on_hover_text(
                        "Use interlaced MPEG-2 encoding when the source reports interlacing.",
                    );
            }
            ui.radio_value(&mut scan.mode, ScanMode::Off, "Off")
                .on_hover_text("Skip deinterlacing and use the default encoder settings.");
            ui.radio_value(&mut scan.mode, ScanMode::Auto, "Auto")
                .on_hover_text("Deinterlace only frames marked as interlaced.");
            ui.radio_value(&mut scan.mode, ScanMode::Force, "Force")
                .on_hover_text("Deinterlace every frame, even when the flags are missing.");
        });
        if matches!(scan.mode, ScanMode::Auto | ScanMode::Force) {
            ui.horizontal(|ui| {
                ui.label("Frame rate");
                ui.radio_value(&mut scan.smooth, false, "Standard")
                    .on_hover_text("One output frame per input frame.");
                ui.radio_value(&mut scan.smooth, true, "Smooth")
                    .on_hover_text(
                        "One frame per deinterlaced field. Converts 29.97 fps to 59.94 fps.",
                    );
            });
        }
        let scan = *scan;
        if !self.replace && s.audio.len() > 1 {
            ui.label("Audio track");
            ComboBox::from_id_salt("audio_track")
                .width(ui.available_width())
                .selected_text(
                    self.audio_track
                        .map_or("All tracks", |i| s.audio[i].label.as_str()),
                )
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.audio_track, None, "All tracks");
                    for (i, track) in s.audio.iter().enumerate() {
                        ui.selectable_value(&mut self.audio_track, Some(i), &track.label);
                    }
                });
        }
        if s.extra {
            ui.colored_label(
                CORAL,
                "Copy only. Extra video, subtitle and data streams will be dropped.",
            );
        }
        ui.weak("Video and audio will be re-encoded.");
        ui.add_space(4.);
        ui.add_enabled_ui(!spans.is_empty(), |ui| {
            let label = if self.replace {
                "Replace original"
            } else {
                "Export copy"
            };
            if action(ui, &format!("{label}    {}", clock(duration(&spans)))).clicked() {
                self.save(ui.ctx(), s.clone(), spans, fmt, scan)
            }
        });
    }
    fn viewer(&mut self, ui: &mut Ui, s: &Source) {
        ui.label(RichText::new(s.path.file_name().unwrap_or_default().to_string_lossy()).strong());
        ui.weak(&s.info);
        let (rect, _) = ui.allocate_exact_size(
            vec2(
                ui.available_width(),
                (ui.available_height() - 172.).max(100.),
            ),
            Sense::hover(),
        );
        let painter = ui.painter();
        painter.rect_filled(rect, 6., Color32::BLACK);
        if let Some(tex) = &self.frame {
            let w = rect.width().min(rect.height() * 16. / 9.);
            painter.image(
                tex.id(),
                Rect::from_center_size(rect.center(), vec2(w, w * 9. / 16.)),
                Rect::from_min_max(Pos2::ZERO, pos2(1., 1.)),
                Color32::WHITE,
            );
        } else {
            painter.text(
                rect.center(),
                Align2::CENTER_CENTER,
                if self.frame_error.is_empty() {
                    "Loading preview…"
                } else {
                    &self.frame_error
                },
                FontId::default(),
                Color32::WHITE,
            );
        }
        ui.horizontal(|ui| {
            ui.colored_label(MINT, RichText::new(clock(self.pos)).monospace().size(18.));
            ui.monospace(format!("/ {}", clock(s.len)));
            if self.loading.is_some() || (self.player.is_some() && self.requested.is_none()) {
                ui.spinner();
            }
        });
        let (bar, response) =
            ui.allocate_exact_size(vec2(ui.available_width(), 36.), Sense::click_and_drag());
        if let Some(p) = response.interact_pointer_pos() {
            self.seek(
                (((p.x - bar.left()) / bar.width()).clamp(0., 1.) * s.len as f32).round() as u64,
            );
        }
        let x = |t: u64| bar.left() + bar.width() * t as f32 / s.len as f32;
        let draw = |a, b, c| {
            ui.painter().rect_filled(
                Rect::from_min_max(pos2(x(a), bar.top() + 6.), pos2(x(b), bar.bottom() - 6.)),
                3.,
                c,
            );
        };
        draw(0, s.len, Color32::from_gray(63));
        if self.remove {
            for &(a, b) in &self.cuts {
                draw(a, b, CORAL)
            }
        }
        if let Some((a, b)) = self.selection(s.len) {
            if !self.remove {
                draw(a, b, MINT)
            } else {
                for t in [a, b] {
                    ui.painter().vline(x(t), bar.y_range(), (2., MINT));
                }
            }
        }
        ui.painter()
            .vline(x(self.pos), bar.y_range(), (3., Color32::WHITE));
        ui.horizontal(|ui| {
            let playing = self.player.is_some();
            let button = Button::new(
                RichText::new(if playing { "Pause" } else { "Play" })
                    .strong()
                    .color(BASE),
            )
            .fill(MINT)
            .min_size(vec2(80., 30.));
            let clicked = ui
                .add_enabled(!self.playback_ranges(s.len).is_empty(), button)
                .clicked();
            ui.checkbox(
                &mut self.limit_playback,
                if self.remove {
                    "Skip removed segments"
                } else {
                    "Lock playback to selected clip"
                },
            );
            #[cfg(windows)]
            ui.add_enabled_ui(!s.audio.is_empty(), |ui| {
                let label = self.preview_track.map_or_else(
                    || {
                        if s.audio.is_empty() {
                            "No audio"
                        } else {
                            "Mute"
                        }
                        .to_owned()
                    },
                    |i| s.audio[i].label.clone(),
                );
                ComboBox::from_id_salt("preview_audio")
                    .width(ui.available_width().min(215.))
                    .truncate()
                    .selected_text(&label)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.preview_track, None, "Mute");
                        for (i, track) in s.audio.iter().enumerate() {
                            ui.selectable_value(&mut self.preview_track, Some(i), &track.label);
                        }
                    })
                    .response
                    .on_hover_text(format!("Playback audio · {label}"));
            });
            let ranges = self.playback_ranges(s.len);
            let changed = self
                .player
                .as_ref()
                .is_some_and(|p| p.spans != ranges || p.track != self.preview_track);
            if clicked || changed {
                self.player = None;
                if !(clicked && playing) && !ranges.is_empty() {
                    match player::Player::start(ui.ctx(), s, ranges, self.pos, self.preview_track) {
                        Ok(player) => {
                            self.loading = None;
                            self.requested = None;
                            self.player = Some(player);
                        }
                        Err(e) => self.status = e,
                    }
                }
                ui.ctx().request_repaint();
            }
        });
        ui.horizontal(|ui| {
            for (label, delta) in [
                ("−10 s", -10000),
                ("−1 s", -1000),
                ("−0.1 s", -100),
                ("+0.1 s", 100),
                ("+1 s", 1000),
                ("+10 s", 10000),
            ] {
                if ui.button(label).clicked() {
                    self.seek(self.pos.saturating_add_signed(delta).min(s.len));
                }
            }
        });
        ui.weak(if self.remove {
            "Orange ranges will be removed. Green marks show the current selection."
        } else {
            "Drag to preview. The green range will be exported."
        });
    }
}
impl eframe::App for App {
    fn update(&mut self, ctx: &Context, _: &mut eframe::Frame) {
        self.poll(ctx);
        let ready = self.busy.is_none();
        TopBottomPanel::top("header")
            .frame(Frame::new().inner_margin(14).fill(BASE))
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Quick EdiTS").strong().size(22.).color(MINT));
                    ui.weak("  /  MPEG-2 editor");
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui
                            .add_enabled(ready, Button::new("Open recording…"))
                            .clicked()
                        {
                            self.pick(ctx)
                        }
                    });
                });
            });
        TopBottomPanel::bottom("status").show(ctx, |ui| {
            if self.progress.is_some() {
                self.export_status(ui);
                return;
            }
            ui.horizontal_wrapped(|ui| {
                if self.busy.is_some() {
                    ui.spinner();
                }
                ui.label(&self.status);
            });
        });
        if let Some(s) = self.src.clone() {
            SidePanel::right("edit")
                .exact_width(320.)
                .resizable(false)
                .frame(Frame::new().fill(PANEL).inner_margin(Margin {
                    top: 0,
                    ..Margin::same(16)
                }))
                .show(ctx, |ui| {
                    ui.add_enabled_ui(ready, |ui| {
                        self.mode_tabs(ui);
                        ScrollArea::vertical().show(ui, |ui| self.controls(ui, &s));
                    });
                });
            CentralPanel::default()
                .frame(Frame::new().fill(BASE).inner_margin(16))
                .show(ctx, |ui| {
                    ui.add_enabled_ui(ready, |ui| self.viewer(ui, &s));
                });
        } else {
            CentralPanel::default()
                .frame(Frame::new().fill(BASE))
                .show(ctx, |ui| {
                    ui.centered_and_justified(|ui| {
                        ui.allocate_ui_with_layout(
                            vec2(390., 200.),
                            Layout::top_down(Align::Center),
                            |ui| {
                                ui.colored_label(MINT, RichText::new("MPEG-2   /   OTA").strong());
                                ui.label(RichText::new("Edit a recording").size(32.).strong());
                                ui.label("Extract a clip or cut out multiple segments.");
                                ui.add_space(16.);
                                ui.add_enabled_ui(ready, |ui| {
                                    if action(ui, "Open recording…").clicked() {
                                        self.pick(ctx)
                                    }
                                });
                                ui.weak("Transport and program streams · TS, M2TS, MPG");
                            },
                        );
                    });
                });
        }
    }
}
fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: ViewportBuilder::default()
            .with_inner_size([1120., 740.])
            .with_min_inner_size([900., 610.]),
        ..Default::default()
    };
    eframe::run_native(
        "Quick EdiTS",
        options,
        Box::new(|cc| {
            let mut v = Visuals::dark();
            v.selection.bg_fill = Color32::from_rgb(26, 99, 88);
            v.hyperlink_color = MINT;
            cc.egui_ctx.set_visuals(v);
            cc.egui_ctx.style_mut(|style| {
                style.spacing.item_spacing = vec2(8., 8.);
                style.spacing.button_padding = vec2(9., 6.);
            });
            Ok(Box::new(App::default()))
        }),
    )
}

#[cfg(test)]
mod ui_tests {
    use super::*;

    #[test]
    fn playback_follows_active_mode() {
        let mut app = App {
            marks: [clock(100), clock(300)],
            cuts: vec![(200, 500), (400, 700)],
            ..Default::default()
        };
        assert_eq!(app.playback_ranges(1000), [(0, 1000)]);
        app.limit_playback = true;
        assert_eq!(app.playback_ranges(1000), [(100, 300)]);
        app.marks[0].clear();
        assert!(app.playback_ranges(1000).is_empty());
        app.remove = true;
        assert_eq!(app.playback_ranges(1000), [(0, 200), (700, 1000)]);
        app.cuts.push((0, 1000));
        assert!(app.playback_ranges(1000).is_empty());
        app.cuts.clear();
        assert_eq!(app.playback_ranges(1000), [(0, 1000)]);
    }

    #[test]
    fn switch_modes_without_losing_removals() {
        let ctx = Context::default();
        let mut app = App {
            cuts: vec![(100, 900)],
            ..Default::default()
        };
        for (x, remove) in [(210., true), (50., false)] {
            let pos = pos2(x, 23.);
            // Render once before clicking so egui has widget bounds for hit testing.
            for pressed in [None, Some(true), Some(false)] {
                let input = RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(288., 160.))),
                    events: pressed
                        .map(|pressed| {
                            vec![
                                eframe::egui::Event::PointerMoved(pos),
                                eframe::egui::Event::PointerButton {
                                    pos,
                                    button: PointerButton::Primary,
                                    pressed,
                                    modifiers: Modifiers::NONE,
                                },
                            ]
                        })
                        .unwrap_or_default(),
                    ..Default::default()
                };
                let _ = ctx.run(input, |ctx| {
                    CentralPanel::default().frame(Frame::NONE).show(ctx, |ui| {
                        ui.spacing_mut().item_spacing = vec2(8., 8.);
                        ui.spacing_mut().button_padding = vec2(9., 6.);
                        app.mode_tabs(ui);
                        assert!(ui.min_rect().width() <= 289.);
                    });
                });
            }
            assert_eq!(app.remove, remove);
            assert_eq!(app.cuts, [(100, 900)]);
        }
    }
}
