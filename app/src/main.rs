//! Fateloom: the window app of the Obelisk Chamber mod merger. It shows which installed mods clash, lets the player pick how
//! each table conflict is settled, writes the merged mod (00-Merged) and reports what every code mod hooks. The work itself is
//! the fateloom library (core/); this is only the window.

#![cfg_attr(windows, windows_subsystem = "windows")]

mod theme;
mod work;

use eframe::egui::{self, Align, Color32, CornerRadius, Frame, Layout, Margin, RichText, Stroke, Vec2};
use fateloom::movehook::Verdict;
use fateloom::code::kind_words;
use fateloom::codefix::State;
use fateloom::folder::Outcome;
use fateloom::host::Kind;
use std::sync::mpsc::{channel, Receiver};
use theme::*;
use work::{Choice, MergeResult, Picks, ScanResult, Settings};

fn main() -> eframe::Result<()> {
    let icon = eframe::icon_data::from_png_bytes(include_bytes!("../assets/logo_256.png")).ok();
    let mut viewport = egui::ViewportBuilder::default().with_title("Fateloom").with_inner_size([1180.0, 760.0]).with_min_inner_size([900.0, 560.0]);
    if let Some(i) = icon {
        viewport = viewport.with_icon(std::sync::Arc::new(i));
    }
    let options = eframe::NativeOptions { viewport, ..Default::default() };
    eframe::run_native("Fateloom", options, Box::new(|cc| Ok(Box::new(App::new(cc)))))
}

#[derive(Clone, Copy, PartialEq)]
enum Page {
    Overview,
    Mods,
    Tables,
    Code,
}

enum Done {
    Scan(Result<ScanResult, String>),
    Merge(Result<MergeResult, String>),
    Remove(Result<String, String>),
    Fix(Result<String, String>),
}

struct App {
    settings: Settings,
    page: Page,
    scan: Option<ScanResult>,
    picks: Picks,
    /// Picks changed since the last scan: the preview is out of date.
    picks_dirty: bool,
    /// The mods folder and program the picks were made for: picks never carry over to another folder.
    picks_for: String,
    busy: Option<&'static str>,
    rx: Option<Receiver<Done>>,
    status: Option<(bool, String)>,
    confirm_remove: bool,
    logo: egui::TextureHandle,
    /// The "Where do you play?" group shown open: true = emulators, false = recomps.
    emulator_open: bool,
}

impl App {
    fn new(cc: &eframe::CreationContext) -> App {
        theme::apply(&cc.egui_ctx);
        let logo = {
            let i = eframe::icon_data::from_png_bytes(include_bytes!("../assets/logo_256.png")).expect("logo");
            let img = egui::ColorImage::from_rgba_unmultiplied([i.width as usize, i.height as usize], &i.rgba);
            cc.egui_ctx.load_texture("logo", img, egui::TextureOptions::LINEAR)
        };
        let settings = Settings::load();
        let mut app = App { settings, page: Page::Overview, scan: None, picks: Picks::new(), picks_dirty: false, picks_for: String::new(), busy: None, rx: None, status: None, confirm_remove: false, logo, emulator_open: false };
        app.emulator_open = app.settings.host.is_emulator();
        if app.settings.check().is_ok() {
            app.start_scan(&cc.egui_ctx);
        }
        app
    }

    fn run(&mut self, ctx: &egui::Context, what: &'static str, f: impl FnOnce(Settings, Picks) -> Done + Send + 'static) {
        if self.busy.is_some() {
            return;
        }
        self.settings.save();
        let (tx, rx) = channel();
        let (s, p, c) = (self.settings.clone(), self.picks.clone(), ctx.clone());
        std::thread::spawn(move || {
            let _ = tx.send(f(s, p));
            c.request_repaint();
        });
        self.rx = Some(rx);
        self.busy = Some(what);
    }

    fn start_scan(&mut self, ctx: &egui::Context) {
        self.run(ctx, "Reading your mods...", |s, p| Done::Scan(work::scan(&s, &p)));
    }

    fn poll(&mut self, ctx: &egui::Context) {
        let Some(rx) = &self.rx else { return };
        let done = match rx.try_recv() {
            Ok(d) => d,
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            // the worker stopped without an answer (it crashed): say so, and let the player go on
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.rx = None;
                self.busy = None;
                self.status = Some((false, "Something went wrong while working on your mods. The merged mod may be left as it was or not finished: read your mods again to see. Please report it with the names of your mods.".into()));
                return;
            }
        };
        self.rx = None;
        self.busy = None;
        match done {
            Done::Scan(Ok(r)) => {
                let for_now = format!("{:?}|{}", self.settings.host, work::clean(&self.settings.mods));
                if for_now != self.picks_for {
                    self.picks.clear();
                    self.picks_for = for_now;
                }
                // the picks the merged mod was made with show as chosen until the player changes them
                for sp in &r.saved_picks {
                    self.picks.entry((sp.path.clone(), sp.sheet.clone(), sp.row.clone(), sp.what.clone())).or_insert(sp.choice.clone());
                }
                self.status = Some((true, format!("Read {} mods. {}", r.mods.iter().filter(|m| !m.merged_mod).count(), r.host_note).trim_end().to_string()));
                self.scan = Some(r);
                self.picks_dirty = false;
            }
            Done::Scan(Err(e)) => self.status = Some((false, e)),
            Done::Merge(Ok(m)) => {
                let mut t = format!("Woven: {} wrote {} merged file(s).", self.settings.out_name(), m.report.written.len());
                if m.captured {
                    t += " Code mods' table edits were captured and woven in.";
                }
                if let Some(e) = &m.capture_error {
                    t += &format!(" Code mods' edits could not be captured ({e}); the game runs them itself.");
                }
                match &m.code_fix {
                    Ok(Some(what)) => t += &format!(" {what}"),
                    Ok(None) => {}
                    Err(e) => t += &format!(" The code patches could not be fixed: {e}"),
                }
                self.status = Some((m.capture_error.is_none() && m.code_fix.is_ok(), t));
                self.start_scan(ctx);
            }
            Done::Merge(Err(e)) => self.status = Some((false, e)),
            Done::Remove(r) | Done::Fix(r) => {
                self.status = Some((r.is_ok(), r.unwrap_or_else(|e| e)));
                self.start_scan(ctx);
            }
        }
    }

    fn mod_color(&self, name: &str) -> Color32 {
        let base = name.trim_end_matches(" (DLL)");
        let base = base.split('/').next().unwrap_or(base);
        match &self.scan {
            Some(s) => s.mods.iter().filter(|m| !m.merged_mod).position(|m| m.name == base || m.name.ends_with(&format!("/{base}"))).map(thread).unwrap_or(MUTED),
            None => MUTED,
        }
    }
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
    Frame::new().fill(color.gamma_multiply(0.25)).stroke(Stroke::new(1.0_f32, color)).corner_radius(CornerRadius::same(12)).inner_margin(Margin::symmetric(10, 3)).show(ui, |ui| {
        ui.horizontal(|ui| {
            let (r, _) = ui.allocate_exact_size(Vec2::new(10.0, 10.0), egui::Sense::hover());
            ui.painter().circle_filled(r.center(), 5.0, color);
            ui.label(RichText::new(text).color(PARCH));
        });
    });
}

fn heading(ui: &mut egui::Ui, text: &str) {
    ui.label(RichText::new(text).font(egui::FontId::new(26.0, theme::heading())).color(GOLD));
}

fn subheading(ui: &mut egui::Ui, text: &str) {
    ui.label(RichText::new(text).font(egui::FontId::new(19.0, theme::bold())).color(PARCH));
}

fn stat(ui: &mut egui::Ui, n: usize, label: &str, color: Color32) {
    Frame::new().fill(DEEP).corner_radius(CornerRadius::same(10)).inner_margin(Margin::symmetric(16, 10)).show(ui, |ui| {
        ui.vertical(|ui| {
            ui.label(RichText::new(n.to_string()).font(egui::FontId::new(30.0, theme::heading())).color(color));
            ui.label(RichText::new(label).color(MUTED));
        });
    });
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll(ctx);

        egui::SidePanel::left("nav").exact_width(230.0).frame(Frame::new().fill(DEEP).inner_margin(Margin::same(16))).show(ctx, |ui| {
            ui.vertical_centered(|ui| {
                ui.add(egui::Image::new(&self.logo).fit_to_exact_size(Vec2::splat(96.0)));
                ui.label(RichText::new("Fateloom").font(egui::FontId::new(30.0, theme::heading())).color(PARCH));
                ui.label(RichText::new("Weave your mods into one").color(GOLD));
            });
            ui.add_space(18.0);
            let n_tables = self.scan.as_ref().map(|s| s.tables.files.len()).unwrap_or(0);
            let n_code = self.scan.as_ref().map(|s| s.code_clashes()).unwrap_or(0);
            let n_mods = self.scan.as_ref().map(|s| s.mods.iter().filter(|m| !m.merged_mod).count()).unwrap_or(0);
            for (p, label, n) in [(Page::Overview, "Overview", None), (Page::Mods, "Threads (mods)", Some(n_mods)), (Page::Tables, "Data tables", Some(n_tables)), (Page::Code, "Code and hooks", Some(n_code))] {
                let selected = self.page == p;
                let text = match n {
                    Some(n) if self.scan.is_some() => format!("{label}   {n}"),
                    _ => label.to_string(),
                };
                let b = egui::Button::new(RichText::new(text).color(if selected { DEEP } else { PARCH })).fill(if selected { GOLD } else { Color32::TRANSPARENT }).min_size(Vec2::new(ui.available_width(), 36.0));
                if ui.add(b).clicked() {
                    self.page = p;
                }
            }
            ui.with_layout(Layout::bottom_up(Align::Center), |ui| {
                ui.label(RichText::new(format!("v{}", env!("CARGO_PKG_VERSION"))).color(MUTED).small());
            });
        });

        egui::TopBottomPanel::bottom("status").frame(Frame::new().fill(DEEP).inner_margin(Margin::symmetric(16, 8))).show(ctx, |ui| {
            ui.horizontal(|ui| {
                if let Some(b) = self.busy {
                    ui.spinner();
                    ui.label(RichText::new(b).color(GOLD));
                } else if let Some((ok, t)) = &self.status {
                    ui.label(RichText::new(t).color(if *ok { SAGE } else { CRIMSON }));
                } else {
                    ui.label(RichText::new("Choose your folders, then Read mods.").color(MUTED));
                }
            });
        });

        egui::CentralPanel::default().frame(Frame::new().fill(NIGHT).inner_margin(Margin::same(20))).show(ctx, |ui| {
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| match self.page {
                Page::Overview => self.overview(ui, ctx),
                Page::Mods => self.mods_page(ui),
                Page::Tables => self.tables_page(ui, ctx),
                Page::Code => self.code_page(ui),
            });
        });

        if self.confirm_remove {
            egui::Window::new(RichText::new("Remove the merged mod?").color(GOLD)).collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
                ui.label(format!("This deletes {} from your mods folder. Your own mods are not touched, and the game goes back to using each mod's own files.", self.settings.out_name()));
                ui.horizontal(|ui| {
                    if ui.button(RichText::new("Remove").color(CRIMSON)).clicked() {
                        self.confirm_remove = false;
                        self.run(ctx, "Removing the merged mod...", |s, _| Done::Remove(work::remove(&s)));
                    }
                    if ui.button("Cancel").clicked() {
                        self.confirm_remove = false;
                    }
                });
            });
        }
    }
}

impl App {
    fn folder_row(ui: &mut egui::Ui, label: &str, hint: &str, value: &mut String, pick_file: Option<(&str, &[&str])>) -> bool {
        let mut changed = false;
        ui.label(RichText::new(label).color(PARCH));
        ui.horizontal(|ui| {
            let w = ui.available_width() - 110.0;
            changed |= ui.add(egui::TextEdit::singleline(value).hint_text(hint).desired_width(w)).changed();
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

    fn overview(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        heading(ui, "Overview");
        ui.add_space(6.0);
        card(ui, |ui| {
            subheading(ui, "Where do you play?");
            ui.horizontal(|ui| {
                // Recomp opens the list of PC ports; Emulator is one choice (only Eden's Switch 2 forks run the game, all with
                // the same mod rules)
                let recomp_on = !self.settings.host.is_emulator();
                let b = egui::Button::new(RichText::new("Recomp (PC port)").color(if recomp_on { GOLD } else { PARCH })).fill(if recomp_on { PANEL_HI } else { Color32::TRANSPARENT });
                if ui.add(b).clicked() {
                    self.emulator_open = false;
                }
                let emu_on = self.settings.host.is_emulator();
                let b = egui::Button::new(RichText::new("Emulator").color(if emu_on { DEEP } else { PARCH })).fill(if emu_on { GOLD } else { PANEL_HI });
                if ui.add_enabled(self.busy.is_none(), b).on_hover_text("Eden's Switch 2 forks: Eglantine, Lichii, Fortune's Eden, Orchid, Fritchii and others").clicked() && !emu_on {
                    self.emulator_open = true;
                    // a PC port's exe and hook list mean nothing to the emulator
                    self.settings.exe.clear();
                    self.settings.sites.clear();
                    self.settings.host = Choice::EdenFamily;
                    self.scan = None;
                }
            });
            if !self.emulator_open {
                ui.horizontal_wrapped(|ui| {
                    ui.add_space(14.0);
                    for (c, name, what, _) in &work::RECOMPS {
                        let on = self.settings.host == *c;
                        let b = egui::Button::new(RichText::new(*name).color(if on { DEEP } else { PARCH })).fill(if on { GOLD } else { PANEL_HI });
                        if ui.add_enabled(self.busy.is_none(), b).on_hover_text(*what).clicked() && !on {
                            // ObeliskChamber.exe and fefw.exe (shared by fefw-recomp and EmblemWeave) don't carry over to the other
                            if (self.settings.host == Choice::ObeliskChamber) != (*c == Choice::ObeliskChamber) {
                                self.settings.exe.clear();
                                self.settings.sites.clear();
                            }
                            self.settings.host = *c;
                            self.scan = None;
                        }
                    }
                });
            }
            if self.settings.host.is_emulator() {
                ui.label(RichText::new("Fortune's Weave is a Switch 2 game: only Eden's Switch 2 forks run it (Eglantine, Lichii, Fortune's Eden, Orchid, Fritchii...). Ryujinx and the Switch 1 emulators don't.").color(MUTED).small());
            }
            ui.label(RichText::new(match self.settings.host {
                Choice::EdenFamily => "Your mods folder is the game's folder in the emulator's load folder: right-click the game, Open Mod Data Location. Mods you switch off in the game's Properties (Add-Ons) are left out. The first mod by name wins a file, so the merged mod is 00-Merged.",
                Choice::FefwRecomp | Choice::EmblemWeave => "Your mods folder is the one fefw.ini names ([fs] mods, usually mods beside the game). Folders starting with - or _ are off. The last mod by name wins a file, so the merged mod is zz-Merged.",
                Choice::ObeliskChamber => "Your mods folder is the one ObeliskChamber.ini names ([fs] mods). mod.ini switches count, and code mods' table edits can be woven in.",
            }).color(MUTED).small());
        });
        ui.add_space(10.0);
        card(ui, |ui| {
            ui.horizontal(|ui| {
                subheading(ui, "Your folders");
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if self.settings.host.is_emulator() {
                        if ui.add_enabled(self.busy.is_none(), egui::Button::new("Find my mods folder")).on_hover_text("Looks in the emulator's usual folders for this game's mods").clicked() {
                            let found = Settings::find_emulator_mods(self.settings.kind());
                            match found.first() {
                                Some(p) => {
                                    self.settings.mods = p.display().to_string();
                                    let more = if found.len() > 1 { format!(" ({} more found; Browse to pick another)", found.len() - 1) } else { String::new() };
                                    self.status = Some((true, format!("Found {}{more}", p.display())));
                                }
                                None => self.status = Some((false, "No mods folder with this game's data mods found in the usual places; use Browse.".into())),
                            }
                        }
                    } else if ui.button(if self.settings.host == Choice::ObeliskChamber { "Fill from ObeliskChamber.ini..." } else { "Fill from fefw.ini..." }).on_hover_text("Reads the game's mods folder and romfs from its settings file").clicked() {
                        if let Some(p) = rfd::FileDialog::new().add_filter("settings", &["ini"]).pick_file() {
                            match self.settings.from_game_ini(&p) {
                                Ok(()) => self.status = Some((true, "Folders filled from the game's settings.".into())),
                                Err(e) => self.status = Some((false, e)),
                            }
                        }
                    }
                });
            });
            let emu = self.settings.host.is_emulator();
            Self::folder_row(ui, "Mods folder", if emu { "e.g. ...\\load\\<game's title id>" } else { "e.g. C:\\ObeliskChamber\\mods" }, &mut self.settings.mods, None);
            Self::folder_row(ui, if emu { "Game romfs (right-click the game in the emulator: Dump RomFS)" } else { "Game romfs (from your dump)" }, "", &mut self.settings.romfs, None);
            Self::folder_row(ui, "Update romfs (only for a dump of just the update's files; else leave empty)", "", &mut self.settings.romfs_patch, None);
            if !emu && self.settings.host != Choice::ObeliskChamber {
                Self::folder_row(ui, "fefw.exe (to find the game's own hook list; optional)", "", &mut self.settings.exe, Some(("fefw.exe", &["exe"])));
            }
            if !emu {
                Self::folder_row(ui, "The game's own hook list (a .sites file; optional, leave empty to find it beside the exe)", "", &mut self.settings.sites, Some(("hook list", &["sites"])));
                Self::folder_row(ui, "Another game version's code file, \"main\" (optional: finds where hooks made for that version belong in yours)", "", &mut self.settings.other_code, Some(("main", &[])));
            }
            if self.settings.host == Choice::ObeliskChamber {
                Self::folder_row(ui, "ObeliskChamber.exe (to weave code mods' table edits in, and to find its hook list; optional)", "", &mut self.settings.exe, Some(("ObeliskChamber.exe", &["exe"])));
                ui.horizontal(|ui| {
                    ui.label("When two mods have the same file:");
                    ui.radio_value(&mut self.settings.last_wins, false, "first by name wins (default)");
                    ui.radio_value(&mut self.settings.last_wins, true, "last wins (mod_priority = last)");
                });
            }
            ui.add_space(4.0);
            if ui.add_enabled(self.busy.is_none(), egui::Button::new(RichText::new("Read mods").color(DEEP)).fill(GOLD)).clicked() {
                self.start_scan(ctx);
            }
        });
        ui.add_space(10.0);
        let Some(s) = &self.scan else {
            card(ui, |ui| {
                ui.label(RichText::new("Fateloom finds where your mods clash and weaves the data tables they share into one merged mod. Your own mods are never changed.").color(MUTED));
            });
            return;
        };
        let merged_files = s.tables.files.iter().filter(|f| matches!(f.outcome, Outcome::Merged { .. })).count();
        let whole = s.tables.files.len() - merged_files;
        let conflicts: usize = s.tables.files.iter().map(|f| match &f.outcome { Outcome::Merged { conflicts } => conflicts.len(), _ => 0 }).sum();
        let code_clash = s.code_clashes();
        card(ui, |ui| {
            subheading(ui, "What Fateloom found");
            ui.horizontal_wrapped(|ui| {
                stat(ui, s.mods.iter().filter(|m| !m.merged_mod).count(), "mods", PARCH);
                stat(ui, merged_files, "tables to weave", TEAL);
                stat(ui, conflicts, "places mods disagree", if conflicts > 0 { GOLD } else { SAGE });
                stat(ui, whole, "files that can't be merged", if whole > 0 { GOLD } else { SAGE });
                stat(ui, code_clash, "code clashes", if code_clash > 0 { CRIMSON } else { SAGE });
            });
            if !s.tables.kept_live.is_empty() {
                ui.label(RichText::new(format!("{} code mod edit(s) are left to the game (see Data tables).", s.tables.kept_live.len())).color(MUTED));
            }
        });
        ui.add_space(10.0);
        let out = self.settings.out_name();
        let (state, color) = match &s.merged {
            None => (format!("No merged mod yet. Weaving writes {out} into your mods folder."), MUTED),
            Some(None) => (format!("{out} is up to date with your mods."), SAGE),
            Some(Some(why)) => (format!("{out} is out of date: {why}. Weave again so it matches your mods."), GOLD),
        };
        let mut do_merge = false;
        let mut do_remove = false;
        card(ui, |ui| {
            subheading(ui, "The merged mod");
            ui.label(RichText::new(state).color(color));
            if !s.ahead.is_empty() {
                let one = s.ahead.len() == 1;
                let (pos, fix) = if self.settings.last_wins() {
                    ("after", "before it (for example, take off a leading 'zz', '~' or a letter outside A-Z)")
                } else {
                    ("ahead of", "after it (for example, take off a leading space, '!', '(' or '0')")
                };
                ui.label(RichText::new(format!(
                    "{} {} {pos} {out} by name, so {} own copies of a merged file would win over it. Rename {} so {} {fix}.",
                    s.ahead.join(", "),
                    if one { "sorts" } else { "sort" },
                    if one { "its" } else { "their" },
                    if one { "it" } else { "them" },
                    if one { "it sorts" } else { "they sort" }
                )).color(CRIMSON));
            }
            if self.settings.kind() == Kind::ObeliskChamber && self.settings.obelisk_exe() {
                ui.label(RichText::new("Weaving starts the game once without a window to record code mods' table edits (up to 2 minutes).").color(MUTED).small());
            }
            ui.horizontal(|ui| {
                let label = if s.merged.is_some() { "Weave again" } else { "Weave" };
                // code mods' table edits are only known after the game records them, so weaving can find clashes the preview can't
                let record_first = s.code_wants_tables && !s.capture_used;
                do_merge = ui.add_enabled(self.busy.is_none() && (merged_files > 0 || record_first), egui::Button::new(RichText::new(label).color(DEEP)).fill(GOLD)).clicked();
                if merged_files == 0 && record_first {
                    ui.label(RichText::new("No clash found in data mods yet. Code mods' table edits are only known once weaving records them.").color(MUTED));
                } else if merged_files == 0 {
                    ui.label(RichText::new("No table is changed by two or more mods: nothing to weave.").color(MUTED));
                }
                if s.merged.is_some() {
                    do_remove = ui.add_enabled(self.busy.is_none(), egui::Button::new("Remove merged mod")).clicked();
                }
            });
        });
        if do_merge {
            self.run(ctx, "Weaving...", |s, p| Done::Merge(work::merge(&s, &p)));
        }
        if do_remove {
            self.confirm_remove = true;
        }
    }

    fn mods_page(&mut self, ui: &mut egui::Ui) {
        heading(ui, "Threads");
        ui.label(RichText::new("Every installed mod, in the order the game loads them, with its thread colour.").color(MUTED));
        let Some(s) = &self.scan else { return };
        let off_where = match self.settings.host {
            Choice::ObeliskChamber => "switched off in mod.ini",
            Choice::EdenFamily => "switched off in the emulator",
            _ => "switched off",
        };
        let mut i = 0;
        for m in &s.mods {
            // The merged mod is not a thread of its own; it keeps gold so the mods' colours don't shift once it exists.
            let color = if m.merged_mod { GOLD } else { i += 1; thread(i - 1) };
            card(ui, |ui| {
                ui.horizontal(|ui| {
                    thread_chip(ui, color, &m.name);
                    if m.merged_mod {
                        ui.label(RichText::new("merged mod").color(GOLD));
                    }
                });
                let mut parts = Vec::new();
                if m.has_romfs {
                    parts.push(format!("data files{}", if m.romfs_on { String::new() } else { format!(" ({off_where})") }));
                }
                if !m.dlls.is_empty() {
                    parts.push(format!("code: {}{}", m.dlls.join(", "), if m.exefs_on { String::new() } else { format!(" ({off_where})") }));
                }
                if m.hooks > 0 {
                    parts.push(format!("{} hook(s)", m.hooks));
                }
                ui.label(RichText::new(if parts.is_empty() { "nothing Fateloom reads".into() } else { parts.join("  ·  ") }).color(MUTED));
            });
        }
    }

    fn tables_page(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        heading(ui, "Data tables");
        ui.label(RichText::new("Tables two or more mods change. Every change only one mod makes is kept, and so is every row a mod adds. Where mods change the same value in different ways, choose whose version is used. For rows without a name of their own (like AssetTable's) you can also keep every version: the winning mod's goes lowest, where the game looks last and it wins.").color(MUTED));
        if self.picks_dirty {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Your choices changed: the preview below is from before them.").color(GOLD));
                if ui.add_enabled(self.busy.is_none(), egui::Button::new("Update preview")).clicked() {
                    self.start_scan(ctx);
                }
            });
        }
        let Some(s) = &self.scan else { return };
        if s.tables.files.is_empty() {
            card(ui, |ui| {
                ui.label(RichText::new("No file is in two or more mods. Nothing to weave.").color(SAGE));
            });
        }
        let mut changes: Vec<((String, String, String, String), String)> = Vec::new();
        for f in &s.tables.files {
            card(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    subheading(ui, &f.path);
                    for m in &f.mods {
                        thread_chip(ui, self.mod_color(m), m);
                    }
                });
                match &f.outcome {
                    Outcome::WholeFile { why, used } => {
                        ui.label(RichText::new(format!("Can't be merged ({why}): {used}'s copy is used.")).color(GOLD));
                    }
                    Outcome::Merged { conflicts } => {
                        if conflicts.is_empty() {
                            ui.label(RichText::new("Woven without conflicts: every mod's changes are kept.").color(SAGE));
                        }
                        for c in conflicts {
                            let key = (f.path.clone(), c.sheet.clone(), c.row.clone(), c.what.clone());
                            // a pick for a mod that is not in this conflict now (switched off) shows as not chosen
                            let cur = self.picks.get(&key).cloned().filter(|p| c.options.contains(p));
                            ui.add_space(4.0);
                            Frame::new().fill(DEEP).corner_radius(CornerRadius::same(8)).inner_margin(Margin::same(10)).show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.label(RichText::new(format!("{}  ·  {}", c.sheet, c.row)).font(egui::FontId::new(17.0, theme::bold())));
                                let what = match c.what.as_str() {
                                    "whole row" => "one mod removes this row, another changes it".to_string(),
                                    "added row" => "mods add a row with this name in different ways".to_string(),
                                    w => format!("{w}: changed in different ways"),
                                };
                                ui.label(RichText::new(what).color(MUTED));
                                ui.horizontal_wrapped(|ui| {
                                    for (i, opt) in c.options.iter().enumerate() {
                                        let label = match c.values.get(i).filter(|v| !v.is_empty()) {
                                            Some(v) => {
                                                let v: String = if v.chars().count() > 40 { v.chars().take(39).chain(std::iter::once('…')).collect() } else { v.clone() };
                                                format!("{opt}: {v}")
                                            }
                                            None => opt.clone(),
                                        };
                                        let on = cur.as_deref() == Some(opt.as_str()) || (cur.is_none() && i == 0);
                                        let b = egui::Button::new(RichText::new(label).color(if on { DEEP } else { PARCH })).fill(if on { GOLD } else { PANEL_HI });
                                        if ui.add(b).clicked() && !on {
                                            changes.push((key.clone(), opt.clone()));
                                        }
                                    }
                                    if cur.is_none() {
                                        ui.label(RichText::new(format!("(not chosen yet: {} wins)", c.options[0])).color(MUTED).small());
                                    }
                                });
                            });
                        }
                    }
                }
            });
        }
        if !s.tables.kept_live.is_empty() {
            card(ui, |ui| {
                subheading(ui, "Left to the game");
                ui.label(RichText::new("These code mods' edits are not woven in: the game runs them itself at each start, on top of the merged file.").color(MUTED));
                for (m, f, why) in &s.tables.kept_live {
                    ui.horizontal_wrapped(|ui| {
                        thread_chip(ui, self.mod_color(m), m);
                        ui.label(format!("{f}: {why}"));
                    });
                }
            });
        }
        if self.settings.kind() == Kind::ObeliskChamber && !s.capture_used && !s.code_scan.dlls.is_empty() {
            ui.label(RichText::new("Code mods' table edits are not in this preview: set ObeliskChamber.exe on the Overview and Weave to record them.").color(MUTED).small());
        }
        for (k, p) in changes {
            self.picks.insert(k, p);
            self.picks_dirty = true;
        }
    }

    /// Mods whose patches sit on another mod's hook. Some(true): write the fixed copies; Some(false): take them away.
    fn fix_card(&self, ui: &mut egui::Ui, s: &ScanResult) -> Option<bool> {
        subheading(ui, "Patch and hook on the same spot");
        let state = match &s.fix_state {
            Ok(v) => *v,
            Err(e) => {
                ui.label(RichText::new(e).color(CRIMSON));
                return None;
            }
        };
        for f in &s.fixes {
            for (a, by) in &f.spots {
                ui.horizontal_wrapped(|ui| {
                    thread_chip(ui, self.mod_color(&f.mod_name), &f.mod_name);
                    for m in by {
                        thread_chip(ui, self.mod_color(m), m);
                    }
                    ui.label(RichText::new(format!("0x{a:x}")).monospace().color(GOLD));
                });
            }
            let hooks = f.spots.values().flatten().cloned().collect::<std::collections::BTreeSet<_>>().into_iter().collect::<Vec<_>>().join(" and ");
            let (text, color) = match &f.blocked {
                Some(why) => (format!("Fateloom can't fix this one: {why}. Set up leaves out all of {}'s code patches.", f.mod_name), CRIMSON),
                None if state == State::Current => (format!("Fixed: Set up uses Fateloom's copy of {}'s code patches. At this spot {hooks} decides; everything else {} changes stays in.", f.mod_name, f.mod_name), SAGE),
                None => (format!("Set up would leave out all of {}'s code patches. Fateloom can make a copy of them without this one change, so both mods run and {hooks} decides at this spot.", f.mod_name), GOLD),
            };
            ui.label(RichText::new(text).color(color));
        }
        let mut out = None;
        let idle = self.busy.is_none();
        match state {
            State::Needed => {
                if ui.add_enabled(idle, egui::Button::new(RichText::new("Make both work").color(DEEP)).fill(GOLD)).clicked() {
                    out = Some(true);
                }
            }
            State::Outdated => {
                ui.label(RichText::new("Your mods changed since Fateloom made its copies.").color(GOLD));
                if ui.add_enabled(idle, egui::Button::new(RichText::new("Update the copies").color(DEEP)).fill(GOLD)).clicked() {
                    out = Some(true);
                }
            }
            State::Current | State::None => {}
        }
        if matches!(state, State::Current | State::Outdated) && ui.add_enabled(idle, egui::Button::new("Take the copies away")).clicked() {
            out = Some(false);
        }
        if state != State::None {
            ui.label(RichText::new("Your mods' own files are not changed. Afterwards run ObeliskChamber's Set up (Rebuild the game code), which names the original as left out: that is expected. Play a little with both to see that they get along.").color(MUTED).small());
        }
        out
    }

    /// The mods' hooks against the code the game will run.
    fn hook_check_card(&self, ui: &mut egui::Ui, s: &ScanResult) {
        subheading(ui, "Hooks and the game's code");
        let (all, notes) = match &s.hook_check {
            Ok(r) => r,
            Err(why) => {
                ui.label(RichText::new(why).color(MUTED));
                return;
            }
        };
        let fine = all.iter().filter(|c| c.verdict == Verdict::Fine).count();
        let good = fine == all.len() && notes.is_empty();
        ui.label(RichText::new(format!("{fine} of {} hooks: no other change found at their spot in the game's code.", all.len())).color(if good { SAGE } else { GOLD }));
        for n in notes {
            ui.label(RichText::new(n).color(MUTED).small());
        }
        for c in all.iter().filter(|c| c.verdict != Verdict::Fine) {
            let (what, color) = match &c.verdict {
                Verdict::Changed(by) if by.iter().all(|m| s.code_fix(m, c.addr).is_some()) => continue,
                Verdict::Changed(by) if by.iter().all(|m| s.fixes.iter().any(|f| f.mod_name == *m && f.blocked.is_none() && f.spots.contains_key(&c.addr))) => {
                    (format!("{} changes the exact spot this hook is on. Fateloom can make both work, see above.", by.join(" and ")), GOLD)
                }
                Verdict::Changed(by) => (format!("{0} changes the exact spot this hook is on, so they can't be combined. {1}.", by.join(" and "), fateloom::host::on_patched_hook(&by.join(" and "))), CRIMSON),
                Verdict::Moved(to) => (format!("Made for another game version. The same spot in yours is 0x{to:x}: the mod's maker can use that to update it."), GOLD),
                Verdict::Gone => ("Needs a look: no spot in the game's code is clearly the one this hook was made for.".into(), CRIMSON),
                Verdict::OtherVersion => ("Made for another game version. Set that version's code file on the Overview to look for the spot in yours.".into(), GOLD),
                Verdict::Fine => continue,
            };
            ui.horizontal_wrapped(|ui| {
                thread_chip(ui, self.mod_color(&c.mod_name), &c.mod_name);
                ui.label(RichText::new(format!("0x{:x}", c.addr)).monospace().color(GOLD));
            });
            ui.label(RichText::new(what).color(color).small());
        }
    }

    fn code_page(&mut self, ui: &mut egui::Ui) {
        heading(ui, "Code and hooks");
        let obelisk = !self.settings.host.is_emulator();
        ui.label(RichText::new(if obelisk {
            "What each code mod hooks or patches, in its maker's words where the mod includes a hooks.txt, and where mods clash."
        } else {
            "Where two mods' code patches (exefs .pchtxt, .ips) write the same bytes: only one of them can work there."
        }).color(MUTED));
        let Some(s) = &self.scan else { return };
        if !s.sites_note.is_empty() {
            ui.label(RichText::new(&s.sites_note).color(if s.built_in_checked { MUTED } else { GOLD }).small());
        }
        let clashes = s.code_clashes();
        let mut fix = None;
        card(ui, |ui| {
            subheading(ui, if clashes == 0 { "No code clashes" } else { "Clashes" });
            if clashes == 0 {
                ui.label(RichText::new("No two mods hook the same place or patch the same bytes.").color(SAGE));
            }
            for x in &s.code.shared_sites {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(format!("0x{:x}", x.addr)).monospace().color(CRIMSON));
                    for (m, k, _) in &x.by {
                        thread_chip(ui, self.mod_color(m), &format!("{m} ({k})"));
                    }
                });
                let all_inline = x.by.iter().all(|(_, k, _)| k == "inline");
                ui.label(RichText::new(if all_inline { "Every mod's hook runs, in load order." } else { "The hooks run in load order; the first that says it handled the call stops the ones after it." }).color(MUTED).small());
            }
            for c in &s.code.byte_clashes {
                ui.label(RichText::new(format!("{} and {} patch the same {} byte(s) from 0x{:x}: {} wins.", c.first.0, c.later.0, c.bytes, c.at, c.later.0)).color(CRIMSON));
            }
            for x in s.code.patches_over_sites.iter().filter(|x| s.code_fix(&x.patch.0, x.addr).is_none()) {
                ui.label(RichText::new(format!("{} patches over {}'s hook at 0x{:x}.", x.patch.0, x.site.0, x.addr)).color(CRIMSON));
            }
        });
        if !s.fixes.is_empty() || matches!(s.fix_state, Ok(State::Outdated) | Err(_)) {
            card(ui, |ui| fix = self.fix_card(ui, s));
        }
        if obelisk && !s.code_scan.sites.is_empty() {
            card(ui, |ui| self.hook_check_card(ui, s));
        }
        for m in &s.code.code_mods {
            // an emulator loads only patch files; DLL code mods are ObeliskChamber's
            if !obelisk && m.patch_files == 0 {
                continue;
            }
            card(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    thread_chip(ui, self.mod_color(&m.name), &m.name);
                    if !m.dlls.is_empty() {
                        ui.label(RichText::new(m.dlls.join(", ")).color(MUTED));
                    }
                    if m.patch_files > 0 {
                        ui.label(RichText::new(format!("{} patch file(s)", m.patch_files)).color(MUTED));
                    }
                    if m.tables_live {
                        ui.label(RichText::new("table edits left to the game (merge_tables = off)").color(MUTED));
                    }
                });
                if !m.about.is_empty() {
                    ui.label(RichText::new(&m.about).italics());
                }
                if obelisk && m.hooks.is_empty() {
                    ui.label(RichText::new(format!("No hooks of its own listed. Hooks on {}'s places only show while the game runs, unless the mod lists them in hooks.txt.", self.settings.program_name())).color(MUTED).small());
                }
                for h in &m.hooks {
                    Frame::new().fill(DEEP).corner_radius(CornerRadius::same(8)).inner_margin(Margin::same(8)).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal_wrapped(|ui| {
                            ui.label(RichText::new(format!("0x{:x}", h.addr)).monospace().color(GOLD));
                            ui.label(RichText::new(&h.kind).color(TEAL));
                            let place = match h.place.as_str() {
                                "built-in" => format!("{}'s place", self.settings.program_name()),
                                "another mod's" => "another mod's place".into(),
                                "unknown" => "no known hook place here: it would not run".into(),
                                "not checked" => "not checked".into(),
                                _ => String::new(),
                            };
                            if !place.is_empty() {
                                ui.label(RichText::new(place).color(if h.place == "unknown" { CRIMSON } else { MUTED }).small());
                            }
                        });
                        ui.label(if h.note.is_empty() { RichText::new("The mod doesn't say what this hook does.").color(MUTED) } else { RichText::new(&h.note) });
                        if h.kind != "hook" {
                            ui.label(RichText::new(kind_words(&h.kind)).color(MUTED).small());
                        }
                        if let Some((at, what)) = &h.ours_in_function {
                            let whr = if *at == h.addr { "this instruction" } else { "this function" };
                            ui.label(RichText::new(format!("{} hooks {whr} too (0x{at:x}): {}", self.settings.program_name(), if what.is_empty() { "no comment" } else { what })).color(GOLD).small());
                        }
                    });
                }
            });
        }
        match fix {
            Some(true) => self.run(ui.ctx(), "Making the copies...", |s, _| Done::Fix(work::fix_code(&s).map(|r| r.unwrap_or_else(|| "Nothing to fix.".into())))),
            Some(false) => self.run(ui.ctx(), "Taking the copies away...", |s, _| Done::Fix(work::remove_copies(&s).map(|_| "Took the copies away. Run Set up (Rebuild the game code) before you play.".into()))),
            None => {}
        }
    }
}
