//! Fateloom’s four player pages. Files and merge decisions stay on the worker.
#![cfg_attr(windows, windows_subsystem = "windows")]

mod theme;
mod work;

use eframe::egui::{self, Align, Color32, CornerRadius, Frame, Layout, Margin, RichText, Stroke, Vec2};
use fateloom::{explain, version};
use std::path::PathBuf;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::thread::JoinHandle;
use theme::*;
use work::{Action, Choice, Outcome, Picks, ScanResult, Settings};

fn main() -> eframe::Result<()> {
    theme::load_japanese();
    let icon = eframe::icon_data::from_png_bytes(include_bytes!("../assets/logo_256.png")).ok();
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("Fateloom")
        .with_inner_size([1180.0, 760.0])
        .with_min_inner_size([900.0, 560.0]);
    if let Some(i) = icon {
        viewport = viewport.with_icon(std::sync::Arc::new(i));
    }
    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    eframe::run_native("Fateloom", options, Box::new(|cc| Ok(Box::new(App::new(&cc.egui_ctx)))))
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Page {
    Overview,
    Mods,
    Tables,
    Code,
}

fn card<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    Frame::new()
        .fill(PANEL)
        .stroke(Stroke::new(1.0_f32, PANEL_HI))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::same(14))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        })
        .inner
}

fn thread_chip(ui: &mut egui::Ui, color: Color32, text: &str) {
    Frame::new()
        .fill(color.gamma_multiply(0.25))
        .stroke(Stroke::new(1.0_f32, color))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::symmetric(10, 3))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(Vec2::new(10.0, 10.0), egui::Sense::hover());
                ui.painter().circle_filled(r.center(), 5.0, color);
                ui.add(egui::Label::new(RichText::new(text).color(PARCH)).wrap());
            });
        });
}

fn heading(ui: &mut egui::Ui, text: &str) {
    ui.label(
        RichText::new(text)
            .font(egui::FontId::new(26.0, theme::heading()))
            .color(GOLD),
    );
}

fn subheading(ui: &mut egui::Ui, text: &str) {
    ui.label(
        RichText::new(text)
            .font(egui::FontId::new(19.0, theme::bold()))
            .color(PARCH),
    );
}

impl App {
    fn folder_row(
        ui: &mut egui::Ui,
        label: &str,
        hint: &str,
        value: &mut String,
        pick_file: Option<(&str, &[&str])>,
    ) -> bool {
        let mut changed = false;
        ui.label(RichText::new(label).color(PARCH));
        ui.horizontal(|ui| {
            let w = ui.available_width() - 110.0;
            changed |= ui
                .add(
                    egui::TextEdit::singleline(value)
                        .hint_text(RichText::new(hint).color(MUTED))
                        .desired_width(w),
                )
                .changed();
            if ui.button("Browse...").clicked() {
                let picked = match pick_file {
                    Some((_, [])) => rfd::FileDialog::new().pick_file(), // a file without an extension
                    Some((name, ext)) => rfd::FileDialog::new().add_filter(name, ext).pick_file(),
                    None => rfd::FileDialog::new().pick_folder(),
                };
                if let Some(p) = picked {
                    *value = p.display().to_string();
                    changed = true;
                }
            }
        });
        changed
    }
}

enum Job {
    Start,
    Read,
    Answer(work::Answer),
    Find,
    Import(PathBuf),
    Write(Action),
}
struct Done {
    settings: Settings,
    picks: Picks,
    scan: Option<ScanResult>,
    status: Option<Outcome>,
}

impl Job {
    fn perform(
        self,
        mut settings: Settings,
        mut picks: Picks,
        progress: std::sync::mpsc::Sender<String>,
        mut shown: Option<ScanResult>,
        cancel: Arc<AtomicBool>,
    ) -> Done {
        let cancelled = || cancel.load(Ordering::Relaxed);
        let checking = |why: &str| {
            let text = words(why);
            let stop = if text.ends_with(['.', '?', '!']) { "" } else { "." };
            let _ = progress.send(format!("{text}{stop} Checking the choices…"));
        };
        let mut answered = None;
        let mut dropped = None;
        let mut whole = None;
        let mut earlier = None;
        let mut status = None;
        let mut scan = None;
        let result = (|| -> Result<(), String> {
            match self {
                Self::Start => {
                    settings = Settings::load();
                    if settings.mods.is_empty() {
                        return Ok(());
                    }
                }
                Self::Import(path) => {
                    settings.from_game_ini(&path)?;
                    picks = Picks::default();
                }
                Self::Find => {
                    let found = Settings::find_emulator_mods(settings.kind());
                    if found.len() != 1 {
                        return Err(format!(
                            "Found {} matching folders. Use Browse to choose the one you play with.",
                            found.len()
                        ));
                    }
                    settings.mods = found[0].display().to_string();
                    picks = Picks::default();
                    if settings.romfs.is_empty() {
                        return Ok(());
                    }
                }
                Self::Write(action) => {
                    if action == Action::Weave && shown.is_none() {
                        return Err("Read your mods before weaving.".into());
                    }
                    let result = work::act_reviewed(&settings, &picks, action, shown.as_ref());
                    if result.is_err() {
                        whole = Some(picks.clone());
                        dropped = work::drop_gone(&settings, &mut picks);
                    }
                    drop(shown.take());
                    if result.as_ref().is_ok_and(|o| o.saved || action != Action::Weave) {
                        match action {
                            Action::Weave | Action::Remove => {
                                picks.tables.clear();
                                picks.code.clear();
                                if action == Action::Remove {
                                    picks.alternatives.clear();
                                }
                                picks.versions.clear();
                            }
                            Action::UndoCode => picks.clear_code(),
                            Action::MakeDll => {
                                picks.dlls = Default::default();
                                picks.dlls_cleared = false;
                                picks.reviewed = None
                            }
                            _ => {}
                        }
                    }
                    status = Some(result.unwrap_or_else(|message| Outcome {
                        saved: false,
                        complete: false,
                        message,
                    }));
                }
                Self::Answer(answer) => {
                    if matches!(answer, work::Answer::Code) {
                        earlier = shown.as_ref().and_then(|old| old.patches.as_ref().ok()).map(|p| p.before());
                    }
                    answered = shown
                        .take()
                        .and_then(|old| old.answer(&settings, &mut picks, answer, &checking, &cancelled));
                    if answered.is_none() {
                        whole = Some(picks.clone());
                        dropped = work::drop_gone(&settings, &mut picks);
                    }
                }
                Self::Read => {
                    whole = Some(picks.clone());
                    dropped = work::drop_gone(&settings, &mut picks);
                }
            }
            if let Some(o) = status.as_ref().filter(|o| !o.complete) {
                let _ = progress.send(o.message.clone());
            }
            let mut read = match answered {
                Some(read) => read,
                None => work::read(&settings, &picks, &checking, &cancelled, &|stage| {
                    let _ = progress.send(stage);
                })?,
            };
            if cancelled() {
                return Err("Read cancelled.".into());
            }
            // The quick answer takes a refused click back by itself. After a
            // full read there is only the answer from before the click.
            if let Some((old, worked)) = &earlier {
                if read.patches.as_ref().is_ok_and(|p| p.refuses(old, *worked)) {
                    picks.code = old.clone();
                    work::drop_gone(&settings, &mut picks);
                    read = work::read(&settings, &picks, &checking, &cancelled, &|_| {})?;
                    if let Ok(p) = &mut read.patches {
                        p.declined = Some("That choice can’t be used with your other mods. Your earlier choices are back.".into());
                    }
                }
            }
            // An action and its immediate refresh may report the same saved
            // file or switched-off original. Keep it in the result just once.
            if let Some(outcome) = &status {
                let fresh = |line: &String| !outcome.message.lines().any(|old| old == line);
                read.warnings.retain(fresh);
                read.after.retain(fresh);
            }
            read.warnings.extend(dropped);
            // A disabled recording option must not survive a change of installation.
            picks.capture &= read.can_capture;
            if work::dll::reconcile(&read.dll, &mut picks) {
                read.warnings
                    .push("Dropped a DLL choice because a mod is no longer in the merge. Check Code and hooks.".into());
            }
            if read.valid_game {
                settings.save();
            }
            scan = Some(read);
            Ok(())
        })();
        // Nothing was read, so nothing was dropped. The next read decides again.
        if let (true, Some(whole)) = (result.is_err(), whole) {
            picks = whole;
        }
        if let (true, Some((old, _))) = (cancelled(), earlier) {
            picks.code = old;
        }
        if let Err(why) = result {
            let mut message = status.map(|o| o.message + "\n").unwrap_or_default();
            message.push_str(&why);
            status = Some(Outcome {
                saved: false,
                complete: false,
                message,
            });
        }
        Done {
            settings,
            picks,
            scan,
            status,
        }
    }
}

struct Worker {
    /// The first read brings the saved folders. Any other cancelled job
    /// leaves the folders and answers as they were.
    first: bool,
    answer: bool,
    cancel: Option<Arc<AtomicBool>>,
    input: Settings,
    label: &'static str,
    progress: std::sync::mpsc::Receiver<String>,
    handle: JoinHandle<Done>,
}

struct App {
    settings: Settings,
    page: Page,
    scan: Option<ScanResult>,
    picks: Picks,
    worker: Option<Worker>,
    status: Option<Outcome>,
    confirm: Option<Action>,
    logo: egui::TextureHandle,
}

impl Drop for App {
    fn drop(&mut self) {
        // Closing a native window must not detach a transaction.
        if let Some(w) = self.worker.take() {
            if let Some(stop) = &w.cancel {
                stop.store(true, Ordering::Relaxed);
            }
            let _ = w.handle.join();
        }
    }
}

impl App {
    fn empty(ctx: &egui::Context) -> Self {
        theme::apply(ctx);
        let i = eframe::icon_data::from_png_bytes(include_bytes!("../assets/logo_256.png")).expect("logo");
        let img = egui::ColorImage::from_rgba_unmultiplied([i.width as usize, i.height as usize], &i.rgba);
        let logo = ctx.load_texture("logo", img, egui::TextureOptions::LINEAR);
        Self {
            settings: Settings::default(),
            page: Page::Overview,
            scan: None,
            picks: Picks::default(),
            worker: None,
            status: None,
            confirm: None,
            logo,
        }
    }
    fn new(ctx: &egui::Context) -> Self {
        let mut app = Self::empty(ctx);
        app.start(Job::Start);
        app
    }
    fn start(&mut self, job: Job) {
        if self.worker.is_some() {
            return;
        }
        let input = self.settings.clone();
        let settings = input.clone();
        let picks = self.picks.clone();
        let label = match job {
            Job::Write(Action::Weave) => "Checking tables and code, then weaving…",
            Job::Write(Action::MakeDll) => "Combining DLLs…",
            Job::Write(_) => "Restoring your mods…",
            _ => "Reading your mods…",
        };
        self.status = None;
        let (tx, progress) = std::sync::mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let shown = self.scan.take();
        self.worker = Some(Worker {
            first: matches!(job, Job::Start),
            answer: matches!(job, Job::Answer(_)),
            cancel: (!matches!(job, Job::Write(_))).then(|| cancel.clone()),
            input,
            label,
            progress,
            handle: std::thread::spawn(move || job.perform(settings, picks, tx, shown, cancel)),
        });
    }
    fn poll(&mut self) {
        let Some(w) = &self.worker else { return };
        if self.settings == w.input {
            if let Some(message) = w.progress.try_iter().last() {
                self.status = Some(Outcome {
                    saved: false,
                    complete: false,
                    message,
                });
            }
        }
        if !w.handle.is_finished() {
            return;
        }
        let worker = self.worker.take().unwrap();
        let result = worker.handle.join();
        if worker.cancel.is_some_and(|stop| stop.load(Ordering::Relaxed)) {
            if let Ok(done) = result {
                if worker.first && self.settings == worker.input {
                    self.settings = done.settings;
                } else if worker.answer && self.settings == worker.input {
                    self.picks = done.picks;
                }
            }
            self.status = Some(Outcome {
                saved: false,
                complete: false,
                message: "Read cancelled. Read mods again when you’re ready.".into(),
            });
            return;
        }
        if self.settings != worker.input {
            self.invalidate();
            return;
        }
        match result {
            Ok(done) => {
                self.settings = done.settings;
                self.scan = done.scan;
                self.status = done.status;
                self.picks = done.picks;
            }
            Err(_) => {
                self.invalidate();
                self.status = Some(Outcome {
                    saved: false,
                    complete: false,
                    message: "The job stopped unexpectedly. Read mods again to check the folders before playing."
                        .into(),
                });
            }
        }
    }
    fn invalidate(&mut self) {
        self.scan = None;
        self.status = None;
        self.confirm = None;
        self.picks = Picks::default();
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        self.draw(ctx);
    }
}

fn gold(text: &str) -> egui::Button<'_> {
    egui::Button::new(RichText::new(text).color(DEEP)).fill(GOLD)
}

impl App {
    // A new read can always recover from a failed check. Only a checked
    // preview can tell us whether Weave has work to do.
    fn weave_hint(&self) -> Option<(Page, &'static str)> {
        let Some(s) = &self.scan else {
            return Some((
                Page::Overview,
                if work::clean(&self.settings.mods).is_empty() || work::clean(&self.settings.romfs).is_empty() {
                    "Choose your folders"
                } else {
                    "Read mods to check your folders"
                },
            ));
        };
        if s.folders.items.iter().any(|i| {
            (i.folder.kind.code() || i.folder.kind == fateloom::own::Kind::Tables)
                && (i.folder.off || i.folder.duplicate)
        }) {
            return Some((Page::Overview, "Check the merged folders"));
        }
        if s.patches.is_err() && s.tables.is_err() {
            return Some((Page::Overview, "Check your game folders"));
        }
        if s.tables.is_err() {
            return Some((Page::Tables, "Check the table that couldn’t be merged"));
        }
        if s.tables.as_ref().is_ok_and(|t| t.order_blocked) {
            return Some((Page::Tables, "Rename a mod folder first"));
        }
        let Ok(p) = &s.patches else {
            return Some((Page::Overview, "Check your code settings"));
        };
        if p.needs_omission() {
            return Some((Page::Code, "Choose which patches to leave out"));
        }
        if p.needs_winner() {
            return Some((Page::Code, "Choose which mod should win"));
        }
        if p.state.is_err() {
            return Some((Page::Code, "Check the code changes"));
        }
        if s.needs_weave(&self.picks) {
            return None;
        }
        if p.partial() || !s.versions.code.problems.is_empty() {
            return Some((Page::Code, "Review the remaining code changes"));
        }
        if s.versions.mods.values().any(|m| m.skipped) {
            return Some((Page::Overview, "Check the mods left out"));
        }
        if let Some(f) = s.folders.deferred.iter().find(|f| f.returned.is_some()) {
            return Some((
                Page::Code,
                if f.dll {
                    "Use Undo DLL merge to restore the returned mod"
                } else {
                    "Use Remove code copies to restore the returned mod"
                },
            ));
        }
        if s.folders
            .items
            .iter()
            .any(|i| i.folder.kind == fateloom::own::Kind::Dlls && !i.folder.off && !i.issues.is_empty())
        {
            return Some((Page::Code, "Undo and make the DLL merge again"));
        }
        if s.dll.choices() > 0 {
            return Some((Page::Code, "Review the DLL choices"));
        }
        if matches!(&s.dll, work::dll::View::Available { plan, installed: false, .. } if !plan.dlls.is_empty()) {
            return Some((Page::Code, "Review the DLLs you can combine"));
        }
        if s.folders.tables || s.folders.code || s.folders.dlls {
            return Some((Page::Overview, "Read mods after making changes"));
        }
        Some((Page::Mods, "No merge needed. Review your mods"))
    }

    fn draw(&mut self, ctx: &egui::Context) {
        self.poll();
        let mut job = None;
        let enabled = self.worker.is_none() && self.confirm.is_none();
        let hint = self.weave_hint();
        let mut follow_link = false;
        egui::SidePanel::left("nav")
            .exact_width(225.)
            .frame(Frame::new().fill(DEEP).inner_margin(Margin::same(16)))
            .show(ctx, |ui| {
                ui.vertical_centered(|ui| {
                    ui.add(egui::Image::new(&self.logo).fit_to_exact_size(Vec2::splat(86.)));
                    ui.label(
                        RichText::new("Fateloom")
                            .font(egui::FontId::new(30., theme::heading()))
                            .color(PARCH),
                    );
                    ui.label(RichText::new("Weave your mods into one").color(GOLD));
                });
                ui.add_space(16.);
                let s = self.scan.as_ref();
                for (page, name, n) in [
                    (Page::Overview, "Overview", None),
                    (Page::Mods, "Threads (mods)", s.map(|s| s.mods.len())),
                    (
                        Page::Tables,
                        "Tables and files",
                        s.and_then(|s| s.tables.as_ref().ok()).map(|t| t.questions.len()),
                    ),
                    (
                        Page::Code,
                        "Code and hooks",
                        s.and_then(|s| s.patches.as_ref().ok().map(|p| (s, p))).map(|(s, p)| {
                            p.summary
                                .questions
                                .iter()
                                .filter(|q| !q.options.is_empty() || !q.individual.is_empty())
                                .count()
                                + usize::from(!p.alternatives.is_empty())
                                + s.dll.choices()
                        }),
                    ),
                ] {
                    let text = n.map_or_else(|| name.to_string(), |count| format!("{name}   {count}"));
                    let selected = self.page == page;
                    let b = egui::Button::new(RichText::new(text).color(if selected { DEEP } else { PARCH }))
                        .fill(if selected { GOLD } else { Color32::TRANSPARENT })
                        .min_size(Vec2::new(ui.available_width(), 36.));
                    if ui.add_enabled(self.confirm.is_none(), b).clicked() {
                        self.page = page;
                    }
                }
                ui.with_layout(Layout::bottom_up(Align::Center), |ui| {
                    ui.label(
                        RichText::new(format!("v{}", env!("CARGO_PKG_VERSION")))
                            .color(MUTED)
                            .small(),
                    );
                    let weave = if enabled && hint.is_none() {
                        gold("Weave")
                    } else {
                        egui::Button::new(RichText::new("Weave").color(MUTED)).fill(Color32::from_gray(65))
                    };
                    if ui
                        .add_enabled(
                            enabled && hint.is_none(),
                            weave.min_size(Vec2::new(ui.available_width(), 40.)),
                        )
                        .clicked()
                    {
                        job = Some(Job::Write(Action::Weave))
                    }
                    if ui
                        .add_enabled(
                            enabled,
                            egui::Button::new("Read mods").min_size(Vec2::new(ui.available_width(), 34.)),
                        )
                        .clicked()
                    {
                        job = Some(Job::Read)
                    }
                });
            });
        egui::TopBottomPanel::bottom("status")
            .frame(Frame::new().fill(DEEP).inner_margin(Margin::symmetric(16, 8)))
            .show(ctx, |ui| {
                if let Some(w) = &self.worker {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        if let Some(stop) = &w.cancel {
                            if stop.load(Ordering::Relaxed) {
                                ui.colored_label(GOLD, "Cancelling…");
                                return;
                            }
                            if ui.button("Cancel").clicked() {
                                stop.store(true, Ordering::Relaxed);
                            }
                        }
                        if let Some(o) = &self.status {
                            egui::ScrollArea::vertical().max_height(108.).show(ui, |ui| {
                                notice(ui, GOLD, &o.message);
                            });
                        } else {
                            ui.colored_label(GOLD, w.label);
                        }
                    });
                } else {
                    let show_clashes = self
                        .scan
                        .as_ref()
                        .is_some_and(|s| s.load_order() != (0, 0) && s.patches.as_ref().is_ok_and(|p| p.state.is_ok()));
                    if let Some(s) = self.scan.as_ref().filter(|_| show_clashes) {
                        if let Some(page) = clash_links(ui, s, enabled, None) {
                            self.page = page;
                            follow_link = true;
                        }
                    }
                    if let Some((target, text)) = hint.filter(|(_, text)| {
                        !show_clashes
                            || !matches!(
                                *text,
                                "Read mods after making changes" | "No merge needed. Review your mods"
                            )
                    }) {
                        if ui
                            .add_enabled(enabled, egui::Link::new(RichText::new(text).color(GOLD).underline()))
                            .clicked()
                        {
                            self.page = target;
                            follow_link = true;
                        }
                    }
                    if let Some(o) = &self.status {
                        egui::ScrollArea::vertical().max_height(90.).show(ui, |ui| {
                            notice(ui, if o.complete { SAGE } else { GOLD }, &o.message);
                        });
                    } else if hint.is_none() {
                        ui.colored_label(GOLD, "Preview only. Weave saves your choices for tables and code.");
                    }
                }
            });
        egui::CentralPanel::default()
            .frame(Frame::new().fill(NIGHT).inner_margin(Margin::same(20)))
            .show(ctx, |ui| {
                let mut area = egui::ScrollArea::vertical()
                    .id_salt(self.page as u8)
                    .auto_shrink([false, false]);
                if follow_link {
                    area = area.vertical_scroll_offset(0.);
                }
                area.show(ui, |ui| {
                    if !enabled {
                        ui.disable()
                    }
                    let old = self.settings.clone();
                    match self.page {
                        Page::Overview => self.overview(ui, &mut job),
                        page => {
                            if let Some(s) = &self.scan {
                                match page {
                                    Page::Mods => mods(ui, s, &mut self.picks, &mut job),
                                    Page::Tables => tables(ui, s, &mut self.picks, &mut job),
                                    Page::Code => code(ui, s, &mut self.picks, &mut job, &mut self.confirm),
                                    _ => {}
                                }
                            } else {
                                heading(
                                    ui,
                                    match page {
                                        Page::Mods => "Threads (mods)",
                                        Page::Tables => "Tables and files",
                                        _ => "Code and hooks",
                                    },
                                );
                                ui.label(if self.worker.is_some() {
                                    "Your results will appear here."
                                } else {
                                    "Read your mods on Overview first."
                                });
                            }
                        }
                    }
                    if old != self.settings {
                        self.invalidate();
                        job = None
                    }
                });
            });
        if let Some(action) = self.confirm {
            let warning=match action {
                Action::Remove=>"Remove the code copies first, then the merged tables and saved choices? Original mods stay installed. Move any files you added to the merged folder somewhere safe first. The DLL merge has its own Undo.",
                Action::MakeDll=>"New, please keep a copy of your saves. Close the game first. Fateloom adds .fateloom-off to each selected DLL name. Keep the original mods installed for settings and saves. Undo restores the names.",
                Action::UndoDll=>"Close the game first. Undo restores original DLL names. Make the merged DLL again to apply new choices.",
                Action::RemoveHelper=>"Remove the old hook helper and its saved choices?",
                _=>"Remove the code copies and their choices? Fateloom restores the original patch names.",
            };
            egui::Window::new("Check before continuing")
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0., 0.])
                .show(ctx, |ui| {
                    ui.set_max_width(430.);
                    ui.colored_label(if action == Action::MakeDll { GOLD } else { PARCH }, warning);
                    ui.horizontal(|ui| {
                        if ui
                            .add(gold(if action == Action::MakeDll {
                                "Make"
                            } else if action == Action::UndoDll {
                                "Undo"
                            } else {
                                "Remove"
                            }))
                            .clicked()
                        {
                            self.confirm = None;
                            job = Some(Job::Write(action))
                        }
                        if ui
                            .add(egui::Button::new("Cancel").stroke(Stroke::new(1_f32, CRIMSON)))
                            .clicked()
                        {
                            self.confirm = None;
                            self.picks.reviewed = None
                        }
                    });
                });
        }
        if let Some(job) = job {
            self.start(job)
        }
        if self.worker.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(50))
        }
    }
}

// Reserve the last measured height for off-screen entries. Unlike fixed-height
// rows, a question can wrap or expand into an arbitrary number of choices.
fn visible(ui: &mut egui::Ui, id: &str, count: usize, estimate: f32, mut add: impl FnMut(&mut egui::Ui, usize)) {
    let key = ui.make_persistent_id((id, ui.available_width() as i32));
    let mut heights = ui.data_mut(|d| d.remove_temp::<Vec<f32>>(key)).unwrap_or_default();
    heights.resize(count, estimate);
    for (i, height) in heights.iter_mut().enumerate() {
        let y = ui.next_widget_position().y;
        let rect = ui.clip_rect();
        if y + *height < rect.top() {
            ui.add_space(*height);
            continue;
        }
        if y > rect.bottom() {
            ui.add_space(heights[i..].iter().sum());
            break;
        }
        ui.push_id((key, i), |ui| add(ui, i));
        *height = (ui.next_widget_position().y - y).max(1.);
    }
    ui.data_mut(|d| d.insert_temp(key, heights));
}

fn lines(ui: &mut egui::Ui, id: &str, items: &[String]) {
    visible(ui, id, items.len(), 32., |ui, i| {
        if id == "details" || id.starts_with("Details") || !technical_line(&items[i]) {
            ui.label(words(&items[i]));
        } else {
            ui.push_id(i, |ui| notice(ui, GOLD, &items[i]));
        }
    });
}

fn folded(ui: &mut egui::Ui, name: &str, items: &[String]) {
    if !items.is_empty() {
        egui::CollapsingHeader::new(format!("{name}  ·  {}", items.len()))
            .id_salt(name)
            .show(ui, |ui| lines(ui, name, items));
    }
}

fn clash_links(ui: &mut egui::Ui, s: &ScanResult, enabled: bool, current: Option<&str>) -> Option<Page> {
    let (tables, code) = s.load_order();
    let mut page = None;
    if tables + code > 0 || current.is_some() {
        ui.horizontal_wrapped(|ui| {
            if let Some(line) = current {
                ui.colored_label(SAGE, line);
            }
            let n = tables + code;
            if n == 0 {
                return;
            }
            ui.colored_label(
                GOLD,
                format!("{n} {} decided by load order", if n == 1 { "clash" } else { "clashes" }),
            );
            for (target, name, count) in [
                (Page::Tables, "Tables and files", tables),
                (Page::Code, "Code and hooks", code),
            ] {
                if count != 0
                    && ui
                        .add_enabled(
                            enabled,
                            egui::Link::new(RichText::new(format!("{name} ({count})")).color(GOLD).underline()),
                        )
                        .clicked()
                {
                    page = Some(target);
                }
            }
        });
    }
    page
}

fn notice(ui: &mut egui::Ui, color: Color32, text: &str) {
    let mut details = Vec::new();
    for line in text.lines() {
        if technical_line(line) {
            details.push(line.to_owned());
        } else {
            ui.colored_label(color, words(line));
        }
    }
    if !details.is_empty() {
        if details.len() == text.lines().count() {
            ui.colored_label(GOLD, "Check the files in Details. Close the game and try again.");
        }
        folded(ui, "Details", &details);
    }
}

fn technical_line(line: &str) -> bool {
    line.contains("0x") || line.contains("os error ")
}

fn words(text: &str) -> String {
    // Windows puts this prefix before a resolved path.
    text.replace(r"\\?\UNC\", r"\\")
        .replace(r"\\?\", "")
        .replace("Use folders --undo-code to restore it.", "Use Remove code copies to restore it.")
        .replace("Then run folders --undo-code", "Then use Remove code copies")
        .replace("before using folders --undo-code", "before using Remove code copies")
        .replace("folders --undo-code", "Remove code copies")
        .replace("See --details for the --win choices.", "")
        .replace("--details", "Details")
        .replace("The plan isn't settled.", "You still need to choose.")
        .replace(
            "Supply the matching original main with --game-code.",
            "Put the original exefs folder beside romfs.",
        )
        .replace("Use --no-update-mod to stop.", "Choose Take back to stop.")
        .replace(
            "with --romfs and --patch or --older, or clear the choice with --auto-version",
            "on Overview, or take back the choice",
        )
        .replace("Give --romfs", "Choose the game folder")
}

fn version_buttons(ui: &mut egui::Ui, m: &version::Mod, v: &version::Report, picks: &mut Picks, job: &mut Option<Job>) {
    use version::Choice::*;
    if let Some(note) = &m.warning {
        notice(ui, GOLD, note);
    }
    if m.updating {
        ui.label("Updating this mod’s tables for 1.2.0.");
    }
    if !(m.can_update || m.can_keep || m.updating || m.keeping || v.unchecked_updates.contains(&m.name)) {
        return;
    }
    let mut choice = None;
    ui.horizontal_wrapped(|ui| {
        if m.can_update && !m.updating && ui.button("Update this mod’s tables").clicked() {
            choice = Some(Update)
        }
        if m.can_keep && !m.keeping && ui.button("It is for my version").clicked() {
            choice = Some(Keep)
        }
        if (m.updating || m.keeping || v.unchecked_updates.contains(&m.name)) && ui.button("Take back").clicked() {
            choice = Some(Automatic)
        }
    });
    if let Some(choice) = choice {
        picks.versions.insert(m.name.clone(), choice);
        *job = Some(Job::Read)
    }
}

impl App {
    fn overview(&mut self, ui: &mut egui::Ui, job: &mut Option<Job>) {
        heading(ui, "Overview");
        let available = self.scan.is_some();
        let s = &mut self.settings;
        egui::CollapsingHeader::new("Where you play and your folders")
            .default_open(!available)
            .id_salt(("folders", available))
            .show(ui, |ui| {
                card(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        for (c, name, hint, _) in work::EMULATORS.iter().chain(&work::RECOMPS) {
                            if ui
                                .selectable_label(
                                    *c == s.host,
                                    RichText::new(*name).color(if *c == s.host { DEEP } else { PARCH }),
                                )
                                .on_hover_text(*hint)
                                .clicked()
                                && *c != s.host
                            {
                                s.host = *c;
                                s.exe.clear();
                                s.sites.clear();
                                s.other_code.clear();
                            }
                        }
                    });
                    if s.host.is_emulator() {
                        ui.colored_label(
                            MUTED,
                            "In your emulator, right-click the game and open its mod data location.",
                        );
                        if ui.button("Find my mods folder").clicked() {
                            *job = Some(Job::Find)
                        }
                    } else {
                        let file = if s.host == Choice::ObeliskChamber {
                            "ObeliskChamber.ini"
                        } else {
                            "fefw.ini"
                        };
                        if ui.button(format!("Fill from {file}…")).clicked() {
                            if let Some(path) = rfd::FileDialog::new().add_filter("settings", &["ini"]).pick_file() {
                                *job = Some(Job::Import(path))
                            }
                        }
                    }
                    Self::folder_row(
                        ui,
                        "Mods folder",
                        "The folder that holds all your mods",
                        &mut s.mods,
                        None,
                    );
                    Self::folder_row(
                        ui,
                        "Game romfs",
                        "Your untouched dump, with GameData inside",
                        &mut s.romfs,
                        None,
                    );
                    Self::folder_row(
                        ui,
                        "Update romfs",
                        "Only for an update containing just the changed files",
                        &mut s.romfs_patch,
                        None,
                    );
                    Self::folder_row(
                        ui,
                        "Other version’s romfs",
                        "Optional complete dump for comparison or updating tables",
                        &mut s.romfs_older,
                        None,
                    );
                    if !s.host.is_emulator() {
                        Self::folder_row(
                            ui,
                            "Game program",
                            "Optional, to check the game settings and code",
                            &mut s.exe,
                            Some(("Game program", &["exe"])),
                        );
                        ui.collapsing("More code checks", |ui| {
                            Self::folder_row(
                                ui,
                                "The program’s hook list",
                                "Optional, found beside the program if available",
                                &mut s.sites,
                                Some(("Hook list", &["sites"])),
                            );
                            Self::folder_row(
                                ui,
                                "Other version’s main code file",
                                "Optional, to check moved hooks",
                                &mut s.other_code,
                                Some(("main", &[])),
                            );
                        });
                    }
                    if s.host == Choice::ObeliskChamber {
                        ui.horizontal_wrapped(|ui| {
                            ui.label("Which file wins?");
                            ui.radio_value(&mut s.last_wins, false, "First by name");
                            ui.radio_value(&mut s.last_wins, true, "Last by name");
                        });
                    }
                });
            });
        let Some(r) = &self.scan else { return };
        let v = &r.versions;
        let current = r.current(&self.picks);
        if let Some(page) = clash_links(ui, r, true, current.as_deref()) {
            self.page = page;
        }
        card(ui, |ui| {
            subheading(
                ui,
                &format!(
                    "{}  ·  Game {}  ·  {} {}",
                    s.program_name(),
                    v.game.version.label(),
                    r.mods.len(),
                    if r.mods.len() == 1 { "mod" } else { "mods" }
                ),
            );
            ui.colored_label(
                MUTED,
                format!("Tables — {}     Code — {}", v.game.tables.label(), v.game.code.label()),
            );
            if current.is_some() {
                if let Some(note) = v.comparison_hint.and_then(|i| v.notes.get(i)) {
                    ui.label(note);
                }
                let other = r
                    .warnings
                    .iter()
                    .filter(|n| Some(*n) != v.comparison_hint.and_then(|i| v.notes.get(i)))
                    .cloned()
                    .collect::<Vec<_>>();
                folded(ui, "Details", &other);
            } else {
                lines(ui, "warnings", &r.warnings);
            }
            if let Err(e) = &r.tables {
                if !r.warnings.contains(e) {
                    notice(ui, GOLD, &format!("Tables can’t be written. {e}"));
                }
            }
            match &r.patches {
                Err(e) if !r.warnings.contains(e) => {
                    notice(ui, GOLD, e);
                }
                Ok(p) if p.needs_winner() || p.needs_omission() => {}
                Ok(p) if p.state.is_err() => {
                    if let Some(why) = p.refusal() {
                        notice(ui, GOLD, &why);
                    }
                }
                Ok(p) if p.partial() => {
                    ui.colored_label(
                        GOLD,
                        "Only some code changes can be used. Check Code and hooks before playing.",
                    );
                }
                _ => {}
            }
            lines(ui, "after", &r.after);
            if !s.host.is_emulator() && r.can_capture {
                if ui
                    .checkbox(
                        &mut self.picks.capture,
                        "Record DLL edits when weaving (starts ObeliskChamber and runs enabled DLLs)",
                    )
                    .changed()
                {
                    *job = Some(Job::Read)
                }
            }
            if !self.picks.tables.is_empty() || !self.picks.versions.is_empty() || self.picks.code != Default::default()
            {
                if ui.button("Clear unsaved table and code choices").clicked() {
                    self.picks.tables.clear();
                    self.picks.versions.clear();
                    self.picks.clear_code();
                    *job = Some(Job::Read)
                }
            }
        });
        let exceptions: Vec<_> = v
            .mods
            .values()
            .filter(|m| {
                m.warning.is_some()
                    || m.updating
                    || m.keeping
                    || m.can_update
                    || m.can_keep
                    || v.unchecked_updates.contains(&m.name)
            })
            .collect();
        visible(ui, "versions", exceptions.len(), 130., |ui, i| {
            card(ui, |ui| {
                let m = exceptions[i];
                subheading(ui, &m.name);
                version_buttons(ui, m, v, &mut self.picks, job);
            })
        });
        let f = &r.folders;
        let list = |ui: &mut egui::Ui| {
            visible(ui, "own", f.items.len(), 94., |ui, i| {
                card(ui, |ui| {
                    let item = &f.items[i];
                    ui.label(item.folder.dir.display().to_string());
                    if item.issues.is_empty() {
                        ui.colored_label(SAGE, "In place and switched on.");
                    } else {
                        lines(ui, "issues", &item.issues);
                        if !item.folder.off && !item.folder.duplicate {
                            ui.colored_label(
                                GOLD,
                                match item.folder.kind {
                                    fateloom::own::Kind::Dlls => "Check the DLL merge under Code and hooks.",
                                    fateloom::own::Kind::Hooks => "Remove the old helper under Code and hooks.",
                                    _ => "Check the named files, then Weave again.",
                                },
                            );
                        }
                    }
                })
            });
        };
        if current.is_some() {
            ui.collapsing("Fateloom folders", list);
        } else if !f.items.is_empty() {
            subheading(ui, "Fateloom folders");
            list(ui);
        }
        if f.tables && ui.button("Remove merged mod").clicked() {
            self.confirm = Some(Action::Remove)
        }
        if f.code && ui.button("Remove code copies").clicked() {
            self.confirm = Some(Action::UndoCode)
        }
    }
}

fn mods(ui: &mut egui::Ui, s: &ScanResult, picks: &mut Picks, job: &mut Option<Job>) {
    heading(ui, "Threads (mods)");
    visible(ui, "mods", s.mods.len(), 106., |ui, i| {
        card(ui, |ui| {
            let m = &s.mods[i];
            thread_chip(ui, thread(i), &m.name);
            ui.horizontal_wrapped(|ui| {
                ui.colored_label(MUTED, &m.parts);
                if let Some(v) = s.versions.mods.get(&m.name) {
                    ui.label(v.version.label());
                }
            });
            if let Some(v) = s.versions.mods.get(&m.name) {
                version_buttons(ui, v, &s.versions, picks, job);
                folded(ui, "Details", &v.evidence);
            }
        })
    });
}

fn answer_button<'a>(name: &'a str, selected: bool, mark: &str) -> egui::Button<'a> {
    if selected {
        egui::Button::new(RichText::new(format!("{name}  ·  {mark}")).color(DEEP))
            .fill(GOLD)
            .wrap()
    } else {
        egui::Button::new(name).wrap()
    }
}

fn option<T>(ui: &mut egui::Ui, o: &explain::OptionText<T>, selected: bool, choose: &mut impl FnMut(&T)) {
    ui.horizontal_wrapped(|ui| {
        if ui.add(answer_button(&o.name, selected, "Used now")).clicked() {
            choose(&o.apply)
        }
        if !o.effect.is_empty() {
            ui.label(words(&o.effect));
        }
    });
    if !o.cost.is_empty() {
        ui.colored_label(GOLD, words(&o.cost));
    }
}

fn question<T>(
    ui: &mut egui::Ui,
    q: &explain::Question<T>,
    extra: &[explain::OptionText<T>],
    mut choose: impl FnMut(&T),
    rows: impl FnOnce(&mut egui::Ui),
) {
    subheading(ui, &words(&q.subject));
    if let Some(current) = &q.current {
        let how = if q.by_load_order { " by load order" } else { "" };
        ui.colored_label(TEAL, format!("Used now{how} — {current}"));
    }
    let reason = words(&q.reason);
    if !reason.trim().is_empty() {
        ui.colored_label(MUTED, reason);
    }
    for o in &q.options {
        option(ui, o, q.current.as_ref() == Some(&o.name), &mut choose)
    }
    if !q.details.is_empty() || !extra.is_empty() || !q.individual.is_empty() {
        ui.collapsing("Details", |ui| {
            for o in extra {
                option(ui, o, q.current.as_ref() == Some(&o.name), &mut choose)
            }
            for (i, o) in q.individual.iter().enumerate() {
                ui.label(format!("Individual choice {}", i + 1));
                option(ui, o, q.current.as_ref() == Some(&o.name), &mut choose);
            }
            lines(ui, "details", &q.details);
            rows(ui);
        });
    }
}

fn row(ui: &mut egui::Ui, r: &work::RowChoice, picks: &mut Picks, job: &mut Option<Job>) {
    let p = &r.pick;
    ui.label(format!("{} · {} · {} · {}", p.path, p.sheet, p.row, p.what));
    ui.horizontal_wrapped(|ui| {
        for name in &r.options {
            if ui.add(answer_button(name, name == &p.choice, "Used now")).clicked() {
                let delta = vec![fateloom::folder::SavedPick {
                    choice: name.clone(),
                    ..p.clone()
                }];
                picks.choose(&delta);
                *job = Some(Job::Answer(work::Answer::Tables(delta)))
            }
        }
    });
}

fn tables(ui: &mut egui::Ui, s: &ScanResult, picks: &mut Picks, job: &mut Option<Job>) {
    heading(ui, "Tables and files");
    let t = match &s.tables {
        Ok(t) => t,
        Err(e) => {
            ui.colored_label(
                GOLD,
                "Weave can’t write these tables. Check the named mods and game versions on Overview.",
            );
            notice(ui, GOLD, e);
            if !picks.tables.is_empty() && ui.button("Take back unsaved table choices").clicked() {
                picks.tables.clear();
                *job = Some(Job::Read)
            }
            return;
        }
    };
    if t.questions.is_empty() {
        ui.label("No choices to make here.");
    }
    visible(ui, "table-questions", t.questions.len(), 308., |ui, i| {
        card(ui, |ui| {
            let q = &t.questions[i];
            let mut chosen = None;
            question(
                ui,
                &q.question,
                &q.extra,
                |delta| chosen = Some(delta.clone()),
                |ui| {
                    subheading(ui, "Choose individual changes");
                    visible(ui, "rows", t.rows[i].len(), 82., |ui, j| {
                        row(ui, &t.rows[i][j], picks, job)
                    });
                },
            );
            if let Some(delta) = chosen {
                picks.choose(&delta);
                *job = Some(Job::Answer(work::Answer::Tables(delta)))
            }
        })
    });
    if !t.looks.is_empty() {
        card(ui, |ui| {
            subheading(ui, "Looks that apply over other mods’ looks");
            lines(ui, "looks", &t.looks);
            folded(ui, "Every pair of mods", &t.look_pairs);
        });
    }
    lines(ui, "table notes", &t.notes);
    folded(ui, "Combined without a choice", &t.combined);
    folded(ui, "Changed by one mod", &t.single);
    folded(ui, "Other files and removals", &t.other);
}

fn code(ui: &mut egui::Ui, s: &ScanResult, picks: &mut Picks, job: &mut Option<Job>, confirm: &mut Option<Action>) {
    heading(ui, "Code and hooks");
    match &s.patches {
        Err(e) => {
            notice(ui, GOLD, e);
        }
        Ok(p) => {
            if let Some(why) = p.refusal() {
                notice(ui, GOLD, &why);
            } else if p.partial()
                && p.plan.unresolved.is_empty()
                && p.plan.omitted.is_empty()
                && p.plan.skipped.is_empty()
            {
                ui.colored_label(GOLD, "Some code changes couldn’t be checked.");
            }
            if !p.plan.fixes.is_empty() || !p.plan.clashes.is_empty() || !p.alternatives.is_empty() {
                ui.label("Keep your mods installed. Outside ObeliskChamber, replaced patch files get .fateloom-off until you remove the code copies.");
            }
            if let Some(why) = &p.declined {
                notice(ui, GOLD, why);
            }
            // A refusal does not hide the choices that can settle it.
            if !p.alternatives.is_empty() {
                card(ui, |ui| {
                    subheading(ui, "Leave out patches to settle this clash?");
                    ui.label(&p.omission_hint);
                    if p.plan.omitted.is_empty() {
                        ui.colored_label(GOLD, "All patches from the named mods stop working. Their tables, DLLs and hooks stay enabled and may need them.");
                    }
                    for (i, names) in p.alternatives.iter().enumerate() {
                        let label = format!("Leave out patches from {}", names.join(", "));
                        if ui
                            .add(answer_button(&label, names == &p.omissions, "Selected"))
                            .clicked()
                        {
                            picks.omit(&p.omissions, &p.alternatives, i);
                            *job = Some(Job::Answer(work::Answer::Code));
                        }
                    }
                });
            }
            let questions = &p.summary.questions;
            if questions.is_empty() && p.state.is_ok() && p.alternatives.is_empty() && s.dll.choices() == 0 {
                ui.label("No code choices to make.");
            }
            visible(ui, "patches", questions.len(), 148., |ui, i| {
                card(ui, |ui| {
                    question(
                        ui,
                        &questions[i],
                        &[],
                        |delta| {
                            picks.code.extend(delta);
                            picks.alternatives.clear();
                            *job = Some(Job::Answer(work::Answer::Code))
                        },
                        |_| {},
                    );
                })
            });
            if picks.code != Default::default() && ui.button("Clear unsaved code choices").clicked() {
                picks.clear_code();
                *job = Some(Job::Answer(work::Answer::Code));
            }
            for m in &p.omissions {
                if ui.button(format!("Include patches from {m} again")).clicked() {
                    picks.include(m);
                    *job = Some(Job::Answer(work::Answer::Code))
                }
            }
            folded(ui, "Code notes", &p.notes);
            folded(ui, "Details of the code checks", &p.details);
        }
    }
    if s.folders.code && ui.button("Remove code copies").clicked() {
        *confirm = Some(Action::UndoCode)
    }
    if s.folders.helper {
        ui.label("The old hook helper can’t run alongside a merged DLL mod.");
        if ui.button("Remove old hook helper").clicked() {
            *confirm = Some(Action::RemoveHelper)
        }
    }
    dlls(ui, s, picks, confirm);
}

fn dlls(ui: &mut egui::Ui, s: &ScanResult, picks: &mut Picks, confirm: &mut Option<Action>) {
    use work::dll::{Key, View};
    match &s.dll {
        View::Hidden(why) => {
            if !why.is_empty() {
                notice(ui, MUTED, why);
            }
        }
        View::Available {
            plan,
            questions,
            notes,
            details,
            installed,
        } if *installed
            || !plan.dlls.is_empty()
            || !plan.native.is_empty()
            || !questions.is_empty()
            || !notes.is_empty() =>
        {
            card(ui, |ui| {
                subheading(ui, "One DLL mod");
                ui.colored_label(GOLD, "New, please keep a copy of your saves.");
                ui.label("Keep your original mods installed. Fateloom adds .fateloom-off to each combined DLL’s name. Undo restores the names.");
                ui.label(format!(
                    "{} DLLs in the merge  ·  {} running separately",
                    plan.dlls.len(),
                    plan.native.len()
                ));
                folded(ui, "Combined DLLs", &plan.dlls);
                folded(ui, "Run separately", &plan.native);
                lines(ui, "dll-notes", notes);
                folded(ui, "Details", details);
                if !questions.is_empty() {
                    ui.label("From the last play report. The mods may have changed since then.");
                }
                if *installed {
                    ui.label("To apply different choices, use Undo here, then Make again.");
                } else if !plan.dlls.is_empty() {
                    ui.label("After playing, read your mods again to see any choices.");
                }
            });
            visible(ui, "dll-questions", questions.len(), 190., |ui, i| {
                card(ui, |ui| {
                    let q = &questions[i];
                    subheading(ui, &q.subject);
                    ui.label(format!("Last seen — {}", q.current));
                    if !matches!(&q.key, Key::Frame) {
                        for line in &q.words {
                            ui.label(line);
                        }
                        if matches!(q.key, Key::Order(..)) && q.words.is_empty() {
                            ui.label("Fateloom can’t tell what this part of the game does. Try one order and check it in play.");
                        }
                        for name in &q.owners {
                            let selected = match &q.key {
                                Key::Cell(key) => picks.dlls.cells.get(key) == Some(name),
                                Key::Order(k, at) => {
                                    picks.dlls.first.get(&(k.clone(), *at)).and_then(|list| {
                                        if k == "inline" {
                                            list.last()
                                        } else {
                                            list.first()
                                        }
                                    }) == Some(name)
                                }
                                _ => false,
                            };
                            if ui
                                .add(answer_button(&work::dll::label(name, &q.owners), selected, "Selected"))
                                .clicked()
                            {
                                picks.dlls_cleared = false;
                                q.choose(&mut picks.dlls, name)
                            }
                        }
                    }
                    ui.collapsing("Details", |ui| {
                        ui.label(&q.detail);
                    });
                })
            });
            if !installed && !plan.dlls.is_empty() && ui.add(gold("Make merged DLL mod")).clicked() {
                picks.reviewed = Some(plan.clone());
                *confirm = Some(Action::MakeDll)
            }
            if picks.dlls != Default::default() && ui.button("Clear DLL choices").clicked() {
                picks.dlls = Default::default();
                picks.dlls_cleared = true;
            }
            if *installed && picks.dlls_cleared {
                ui.label("The normal order applies after Undo and Make. The installed choices still apply until then.");
            }
        }
        View::Available { .. } => {}
    }
    if (s.folders.dlls || s.folders.deferred.iter().any(|f| f.dll)) && ui.button("Undo DLL merge").clicked() {
        *confirm = Some(Action::UndoDll)
    }
}

#[cfg(test)]
mod tests;
