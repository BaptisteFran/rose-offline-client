use std::{
    sync::mpsc::{self, Receiver, TryRecvError},
    thread,
    time::{Duration, Instant},
};

use anyhow::{anyhow, Context, Result};
use eframe::egui::{self, vec2, Align, Color32, RichText};
use rose_desktop_launcher::{install::UpdateProgress, manifest::Manifest};

use super::{LaunchRequest, Mode, PreparedRelease};

const TITLE: &str = "Rose Portal — Launcher";

// Mirror RoseBrowser's default Modern theme in client/gui/dialogs/templates/mobile-panels.less.
// Use opaque stops for its translucent surfaces and button gradients in the standalone launcher.
const BACKGROUND: Color32 = Color32::from_rgb(3, 29, 35);
const PANEL: Color32 = Color32::from_rgb(7, 42, 47);
const WELL: Color32 = Color32::from_rgb(5, 35, 39);
const TEXT: Color32 = Color32::from_rgb(245, 237, 218);
const MUTED: Color32 = Color32::from_rgb(187, 208, 200);
const GOLD: Color32 = Color32::from_rgb(223, 206, 155);
const BORDER: Color32 = Color32::from_rgba_unmultiplied_const(223, 206, 155, 148);
const TEAL: Color32 = Color32::from_rgb(115, 198, 180);
const BUTTON: Color32 = Color32::from_rgb(13, 61, 67);
const PRIMARY_BUTTON: Color32 = Color32::from_rgb(38, 105, 104);
const BUTTON_HOVER: Color32 = Color32::from_rgb(51, 127, 120);
const BUTTON_ACTIVE: Color32 = Color32::from_rgb(22, 78, 86);

pub(super) fn run(request: LaunchRequest) -> Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_app_id("net.jibestudio.roseportal.native")
            .with_inner_size([760.0, 565.0])
            .with_min_inner_size([540.0, 390.0]),
        ..Default::default()
    };
    eframe::run_native(
        TITLE,
        options,
        Box::new(move |cc| Ok(Box::new(LauncherApp::new(request, &cc.egui_ctx)?))),
    )
    .map_err(|error| anyhow!("opening launcher window: {error}"))
}

#[derive(Clone, Copy)]
enum Phase {
    Fetching,
    CheckingCache,
    Downloading,
    CheckingGame,
}

struct ReleaseNotes {
    version: String,
    revision: u64,
    channel: String,
    text: Option<String>,
}

impl From<&Manifest> for ReleaseNotes {
    fn from(manifest: &Manifest) -> Self {
        Self {
            version: manifest.version.clone(),
            revision: manifest.revision,
            channel: manifest.channel.clone(),
            text: manifest.notes.clone(),
        }
    }
}

enum Event {
    Release(ReleaseNotes),
    Phase(Phase),
    Transfer { received: u64, total: u64 },
    Finished(Result<Box<PreparedRelease>>),
}

enum State {
    Busy(Phase),
    Ready(Box<PreparedRelease>),
    Failed(String),
}

struct LauncherApp {
    request: LaunchRequest,
    logo: egui::TextureHandle,
    receiver: Option<Receiver<Event>>,
    state: State,
    notes: Option<ReleaseNotes>,
    transfer: Option<(u64, u64)>,
    play_error: Option<String>,
}

impl LauncherApp {
    fn new(request: LaunchRequest, ctx: &egui::Context) -> Result<Self> {
        let logo = eframe::icon_data::from_png_bytes(include_bytes!(
            "../../../assets/rose-portal-logo.png"
        ))
        .context("decoding the embedded Rose Portal logo")?;
        let logo = ctx.load_texture(
            "rose-portal-logo",
            egui::ColorImage::from_rgba_unmultiplied(
                [logo.width as usize, logo.height as usize],
                &logo.rgba,
            ),
            egui::TextureOptions::LINEAR,
        );

        let mut visuals = egui::Visuals::dark();
        visuals.panel_fill = BACKGROUND;
        visuals.window_fill = PANEL;
        visuals.extreme_bg_color = WELL;
        visuals.faint_bg_color = PANEL;
        visuals.override_text_color = Some(TEXT);
        visuals.hyperlink_color = GOLD;
        visuals.warn_fg_color = GOLD;
        visuals.selection.bg_fill = BUTTON_ACTIVE;
        visuals.selection.stroke = egui::Stroke::new(1.0_f32, GOLD);
        visuals.widgets.noninteractive.bg_stroke = egui::Stroke::new(1.0_f32, BORDER);
        for (widget, fill, border) in [
            (&mut visuals.widgets.inactive, BUTTON, BORDER),
            (&mut visuals.widgets.hovered, BUTTON_HOVER, GOLD),
            (&mut visuals.widgets.active, BUTTON_ACTIVE, GOLD),
            (&mut visuals.widgets.open, BUTTON_ACTIVE, GOLD),
        ] {
            widget.bg_fill = fill;
            widget.weak_bg_fill = fill;
            widget.bg_stroke = egui::Stroke::new(1.0_f32, border);
        }
        ctx.set_visuals(visuals);

        let mut app = Self {
            request,
            logo,
            receiver: None,
            state: State::Busy(Phase::Fetching),
            notes: None,
            transfer: None,
            play_error: None,
        };
        app.check(ctx);
        Ok(app)
    }

    fn check(&mut self, ctx: &egui::Context) {
        // Drop the previous ready state and its installation lock before requesting another check.
        self.state = State::Busy(Phase::Fetching);
        self.notes = None;
        self.transfer = None;
        self.play_error = None;
        let request = self.request.clone();
        let ctx = ctx.clone();
        let (sender, receiver) = mpsc::channel();
        match thread::Builder::new()
            .name("rose-update".into())
            .spawn(move || {
                let post = |event| {
                    if sender.send(event).is_ok() {
                        ctx.request_repaint();
                    }
                };
                let mut last_transfer = Instant::now();
                let result = request.prepare(Mode::Window, |event| match event {
                    UpdateProgress::Release(manifest) => post(Event::Release(manifest.into())),
                    UpdateProgress::CheckingCache => post(Event::Phase(Phase::CheckingCache)),
                    UpdateProgress::CheckingGame => post(Event::Phase(Phase::CheckingGame)),
                    UpdateProgress::Downloading { received, total } => {
                        if received == 0
                            || received == total
                            || last_transfer.elapsed() >= Duration::from_millis(75)
                        {
                            last_transfer = Instant::now();
                            post(Event::Transfer { received, total });
                        }
                    }
                });
                post(Event::Finished(result.map(Box::new)));
            }) {
            Ok(_) => self.receiver = Some(receiver),
            Err(error) => {
                self.state = State::Failed(format!("Could not start the update check: {error}"))
            }
        }
    }

    fn apply_events(&mut self) {
        while let Some(receiver) = &self.receiver {
            match receiver.try_recv() {
                Ok(Event::Release(notes)) => self.notes = Some(notes),
                Ok(Event::Phase(phase)) => self.state = State::Busy(phase),
                Ok(Event::Transfer { received, total }) => {
                    self.transfer = Some((received, total));
                    self.state = State::Busy(Phase::Downloading);
                }
                Ok(Event::Finished(result)) => {
                    self.receiver = None;
                    self.state = match result {
                        Ok(prepared) => {
                            self.notes = Some((&prepared.release.manifest).into());
                            State::Ready(prepared)
                        }
                        Err(error) => State::Failed(format!("{error:#}")),
                    };
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.receiver = None;
                    self.state = State::Failed("The update check was interrupted.".into());
                }
            }
        }
    }

    fn show_status(&self, ui: &mut egui::Ui) {
        match &self.state {
            State::Busy(Phase::Downloading) => {
                if let Some((received, total)) = self.transfer {
                    let fraction = (received as f64 / total as f64) as f32;
                    ui.label(RichText::new("Downloading update").strong());
                    ui.add(
                        egui::ProgressBar::new(fraction)
                            .desired_width(ui.available_width())
                            .desired_height(8.0)
                            .fill(GOLD),
                    );
                    ui.label(
                        RichText::new(format!(
                            "{} / {}  ·  {:.0}%",
                            byte_label(received),
                            byte_label(total),
                            (fraction * 100.0).floor()
                        ))
                        .color(MUTED),
                    );
                }
            }
            State::Busy(phase) => {
                let (title, detail) = match phase {
                    Phase::Fetching => ("Checking for updates…", "Reading the signed manifest"),
                    Phase::CheckingCache => {
                        ("Checking installed files…", "Existing packs will be reused")
                    }
                    Phase::CheckingGame => (
                        "Verifying the game…",
                        "Checking assets before applying the update",
                    ),
                    Phase::Downloading => unreachable!(),
                };
                ui.horizontal(|ui| {
                    ui.add(egui::Spinner::new().color(GOLD));
                    ui.label(RichText::new(title).strong());
                });
                ui.label(RichText::new(detail).color(MUTED));
            }
            State::Ready(prepared) if prepared.update_warning.is_some() => {
                ui.label(
                    RichText::new("Installed version available")
                        .color(GOLD)
                        .strong(),
                );
                ui.label(RichText::new("The update was not applied").color(MUTED));
            }
            State::Ready(_) => {
                ui.label(RichText::new("Ready to play").color(TEAL).strong());
                let detail = match self.transfer {
                    Some((received, _)) => format!(
                        "{} transferred · Installation verified",
                        byte_label(received)
                    ),
                    None => "Up to date and verified".into(),
                };
                ui.label(RichText::new(detail).color(MUTED));
            }
            State::Failed(_) => {
                ui.label(RichText::new("Update unavailable").color(GOLD).strong());
                ui.label(RichText::new("See the details and try again").color(MUTED));
            }
        }
    }

    fn show_footer(&mut self, ctx: &egui::Context) {
        let busy = matches!(self.state, State::Busy(_));
        let ready = matches!(self.state, State::Ready(_));
        let mut play = false;
        let mut retry = false;
        egui::TopBottomPanel::bottom("launcher-footer")
            .frame(panel_frame(PANEL))
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    let action_width = 220.0;
                    ui.allocate_ui_with_layout(
                        vec2((ui.available_width() - action_width).max(0.0), 54.0),
                        egui::Layout::top_down(Align::Min),
                        |ui| self.show_status(ui),
                    );
                    ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                        play = ui
                            .scope(|ui| {
                                let idle = &mut ui.visuals_mut().widgets.inactive;
                                idle.weak_bg_fill = PRIMARY_BUTTON;
                                idle.bg_stroke.color = GOLD;
                                let button =
                                    egui::Button::new(RichText::new("Play").size(17.0).strong())
                                        .min_size(vec2(96.0, 38.0));
                                ui.add_enabled(ready, button).clicked()
                            })
                            .inner;
                        let retry_text = if ready { "Check again" } else { "Retry" };
                        retry = ui
                            .add_enabled(
                                !busy,
                                egui::Button::new(retry_text).min_size(vec2(91.0, 38.0)),
                            )
                            .clicked();
                    });
                });
            });
        if play {
            if let State::Ready(prepared) = &self.state {
                match prepared.play(true) {
                    Ok(()) => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
                    Err(error) => self.play_error = Some(format!("{error:#}")),
                }
            }
        } else if retry {
            self.check(ctx);
        }
    }

    fn show_notes(&self, ctx: &egui::Context) {
        egui::CentralPanel::default()
            .frame(panel_frame(BACKGROUND))
            .show(ctx, |ui| {
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        if let State::Failed(error) = &self.state {
                            error_card(ui, "Could not prepare the game", error);
                            ui.add_space(12.0);
                        }
                        if let State::Ready(prepared) = &self.state {
                            if let Some(warning) = &prepared.update_warning {
                                error_card(
                                    ui,
                                    "You can still play the last verified version",
                                    warning,
                                );
                                ui.add_space(12.0);
                            }
                        }
                        if let Some(error) = &self.play_error {
                            error_card(ui, "Could not launch the game", error);
                            ui.add_space(12.0);
                        }

                        ui.label(RichText::new("Release notes").size(24.0).strong());
                        ui.add_space(8.0);
                        egui::Frame::new()
                            .fill(PANEL)
                            .stroke(egui::Stroke::new(1.0_f32, BORDER))
                            .corner_radius(12)
                            .inner_margin(egui::Margin::same(18))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                if let Some(notes) = &self.notes {
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(&notes.version).size(18.0).strong(),
                                        )
                                        .wrap(),
                                    );
                                    ui.label(
                                        RichText::new(format!(
                                            "Revision {}  ·  Channel {}",
                                            notes.revision, notes.channel
                                        ))
                                        .color(MUTED),
                                    );
                                    ui.add_space(10.0);
                                    ui.separator();
                                    ui.add_space(8.0);
                                    if let Some(text) = &notes.text {
                                        show_patch_notes(ui, text);
                                    } else {
                                        ui.label(
                                            RichText::new("No notes for this release.")
                                                .color(MUTED),
                                        );
                                    }
                                } else {
                                    ui.label(
                                        RichText::new(
                                            "Release notes will appear here after verification.",
                                        )
                                        .color(MUTED),
                                    );
                                }
                            });
                    });
            });
    }
}

impl eframe::App for LauncherApp {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        self.apply_events();
        egui::TopBottomPanel::top("launcher-header")
            .frame(panel_frame(PANEL))
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.add(
                        egui::Image::from_texture(&self.logo)
                            .fit_to_exact_size(vec2(144.0, 96.0))
                            .corner_radius(8)
                            .alt_text("Rose Portal"),
                    );
                    ui.label(
                        RichText::new("NATIVE DESKTOP CLIENT")
                            .size(11.0)
                            .color(GOLD)
                            .strong(),
                    );
                    ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                        if self.request.source_dir.is_some() {
                            ui.label(RichText::new("LOCAL PREVIEW").small().color(MUTED));
                        }
                    });
                });
            });
        self.show_footer(ctx);
        self.show_notes(ctx);
    }
}

fn panel_frame(color: Color32) -> egui::Frame {
    egui::Frame::new()
        .fill(color)
        .inner_margin(egui::Margin::symmetric(24, 16))
}

fn error_card(ui: &mut egui::Ui, title: &str, detail: &str) {
    egui::Frame::new()
        .fill(PANEL)
        .corner_radius(10)
        .inner_margin(egui::Margin::same(12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(title).color(GOLD).strong());
            egui::CollapsingHeader::new("Technical details")
                .id_salt(title)
                .show(ui, |ui| {
                    ui.add(egui::Label::new(RichText::new(detail).color(MUTED)).wrap());
                });
        });
}

fn show_patch_notes(ui: &mut egui::Ui, text: &str) {
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            ui.add_space(6.0);
        } else if let Some(heading) = line
            .strip_prefix("### ")
            .or_else(|| line.strip_prefix("## "))
            .or_else(|| line.strip_prefix("# "))
        {
            ui.add(egui::Label::new(RichText::new(heading).strong().color(GOLD)).wrap());
        } else if let Some(item) = line.strip_prefix("- ").or_else(|| line.strip_prefix("* ")) {
            ui.horizontal(|ui| {
                ui.label(RichText::new("•").color(GOLD));
                ui.add(egui::Label::new(item).wrap());
            });
        } else {
            ui.add(egui::Label::new(line).wrap());
        }
    }
}

fn byte_label(bytes: u64) -> String {
    let units = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < units.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", units[unit])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_actual_patch_and_full_pack_transfer_sizes() {
        assert_eq!(byte_label(0), "0 B");
        assert_eq!(byte_label(29_596), "28.9 KiB");
        assert_eq!(byte_label(3_105_412_593), "2.9 GiB");
    }
}
