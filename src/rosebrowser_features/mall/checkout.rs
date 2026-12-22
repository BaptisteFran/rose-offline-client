use std::{
    borrow::Cow,
    mem,
    time::{Duration, Instant},
};

use bevy_egui::egui;
use log::Level;
use rose_game_common::messages::client::ClientMessage;
use url::Url;

use super::Requests;
use crate::ui::rose_style::button;

const HANDOFF_WINDOW: Duration = Duration::from_secs(60);
const TIMED_OUT: &str = "Checkout intent expired. Choose Buy Points again when available.";

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Endpoint(Url);

impl Endpoint {
    pub(super) fn configured(value: Option<&str>) -> Result<Self, &'static str> {
        let endpoint = value
            .and_then(Self::parse)
            .ok_or("Buying points requires a valid HTTPS checkout URL.")?;
        // Raw packet/frame logs run before the mall handles a reply. This gate
        // is not a substitute for redaction by the transport and server.
        if log::log_enabled!(target: "tungstenite::protocol", Level::Trace)
            || log::log_enabled!(target: "tungstenite::protocol::frame", Level::Trace)
            || launcher_logging_enabled()
        {
            return Err("Turn off verbose packet, WebSocket, and browser logging to buy points.");
        }
        Ok(endpoint)
    }

    pub(super) fn parse(value: &str) -> Option<Self> {
        let url = crate::protocol::parse_https_page(value)?;
        if url.query_pairs().any(|(key, _)| key == "token") {
            return None;
        }
        Some(Self(url))
    }

    fn handoff_url(&self, token: &str) -> Url {
        let mut url = self.0.clone();
        url.query_pairs_mut().append_pair("token", token);
        url
    }
}

fn launcher_logging_enabled() -> bool {
    // webbrowser 0.8 can log the full command or URL, even with its default
    // stdout/stderr suppression. Do not hand it a credential in that mode.
    log::log_enabled!(target: "webbrowser::common", Level::Debug)
        || log::log_enabled!(target: "webbrowser::unix", Level::Debug)
        || log::log_enabled!(target: "webbrowser::macos", Level::Trace)
}

pub(super) fn launch_browser(url: &str) -> bool {
    !launcher_logging_enabled() && webbrowser::open(url).is_ok()
}

#[cfg_attr(feature = "rmlui", derive(Clone, Copy, PartialEq, Eq))]
pub(super) enum Action {
    Request,
    Open,
    Cancel,
}

pub(super) enum Progress<'a> {
    Waiting,
    Draining,
    Ready(&'a Endpoint),
}

impl Progress<'_> {
    pub(super) fn message(&self) -> Cow<'static, str> {
        match self {
            Self::Waiting => "Requesting browser checkout…".into(),
            Self::Draining => {
                "Waiting for the previous checkout reply. Reconnect if it does not arrive.".into()
            }
            Self::Ready(endpoint) => format!(
                "Checkout opens in your browser at {}.",
                endpoint.0.origin().ascii_serialization()
            )
            .into(),
        }
    }
}

struct Intent {
    endpoint: Endpoint,
    deadline: Instant,
}

impl Intent {
    fn invalidation(&self, endpoint: Option<&Endpoint>, now: Instant) -> Option<&'static str> {
        if now >= self.deadline {
            Some(TIMED_OUT)
        } else if endpoint != Some(&self.endpoint) {
            Some("Browser checkout was canceled because its availability changed.")
        } else {
            None
        }
    }
}

#[derive(Default)]
enum Phase {
    #[default]
    Idle,
    Waiting(Intent),
    // Replies have no request ID. Keep the outstanding slot until this reply
    // is discarded or the connection is replaced, even after a timeout.
    Draining,
    Ready {
        intent: Intent,
        token: String,
    },
}

#[derive(Default)]
pub(super) struct Checkout {
    phase: Phase,
}

impl Checkout {
    pub(super) fn is_waiting(&self) -> bool {
        matches!(self.phase, Phase::Waiting(_))
    }

    pub(super) fn can_request(&self) -> bool {
        matches!(self.phase, Phase::Idle)
    }

    pub(super) fn progress(&self) -> Option<Progress<'_>> {
        match &self.phase {
            Phase::Idle => None,
            Phase::Waiting(_) => Some(Progress::Waiting),
            Phase::Draining => Some(Progress::Draining),
            Phase::Ready { intent, .. } => Some(Progress::Ready(&intent.endpoint)),
        }
    }

    pub(super) fn request(
        &mut self,
        requests: &Requests,
        endpoint: &Endpoint,
        now: Instant,
    ) -> Option<&'static str> {
        if !self.can_request() {
            return None;
        }
        if requests
            .send(ClientMessage::MallDonationTokenRequest)
            .is_err()
        {
            return Some("The game connection is unavailable.");
        }
        self.phase = Phase::Waiting(Intent {
            endpoint: endpoint.clone(),
            deadline: now + HANDOFF_WINDOW,
        });
        None
    }

    pub(super) fn cancel(&mut self) {
        self.phase = match self.phase {
            Phase::Waiting(_) | Phase::Draining => Phase::Draining,
            _ => Phase::Idle,
        };
    }

    pub(super) fn update(
        &mut self,
        endpoint: Option<&Endpoint>,
        now: Instant,
    ) -> Option<&'static str> {
        let intent = match &self.phase {
            Phase::Waiting(intent) | Phase::Ready { intent, .. } => intent,
            _ => return None,
        };
        let notice = intent.invalidation(endpoint, now)?;
        self.cancel();
        Some(notice)
    }

    pub(super) fn receive(&mut self, token: Option<&str>, now: Instant) -> Option<&'static str> {
        self.phase = match mem::take(&mut self.phase) {
            Phase::Draining => Phase::Idle,
            Phase::Waiting(intent) => {
                if now >= intent.deadline {
                    return Some(TIMED_OUT);
                }
                let Some(token) = token.filter(|token| !token.is_empty()) else {
                    return Some("Buying points is not available on this game server right now.");
                };
                Phase::Ready {
                    intent,
                    token: token.to_owned(),
                }
            }
            phase => phase,
        };
        None
    }

    pub(super) fn open(
        &mut self,
        endpoint: &Endpoint,
        now: Instant,
        launch: impl FnOnce(&str) -> bool,
    ) -> Option<&'static str> {
        match mem::take(&mut self.phase) {
            Phase::Ready { intent, token } => {
                if let Some(notice) = intent.invalidation(Some(endpoint), now) {
                    return Some(notice);
                }
                let url = intent.endpoint.handoff_url(&token);
                Some(if launch(url.as_str()) {
                    "Checkout handed to your browser. After completing it, return and click Refresh."
                } else {
                    "Could not open checkout in your browser. Choose Buy Points to start again."
                })
            }
            phase => {
                self.phase = phase;
                None
            }
        }
    }

    pub(super) fn show_request(
        &self,
        ui: &mut egui::Ui,
        endpoint: Result<&Endpoint, &'static str>,
        idle: bool,
    ) -> Option<Action> {
        let mut buy_points = ui.add_enabled(
            idle && endpoint.is_ok() && self.can_request(),
            button("Buy Points…"),
        );
        if let Err(reason) = endpoint {
            buy_points = buy_points.on_disabled_hover_text(reason);
        }
        buy_points.clicked().then_some(Action::Request)
    }

    pub(super) fn show_progress(&self, ui: &mut egui::Ui, idle: bool) -> Option<Action> {
        let progress = self.progress()?;
        ui.weak(progress.message().into_owned());
        if matches!(progress, Progress::Draining) {
            return None;
        }
        let ready = matches!(progress, Progress::Ready(_));
        // Keep the launch control separate from Buy Points, including while
        // waiting, so a double-click on the request can't launch the browser.
        ui.horizontal(|ui| {
            let open = ui
                .add_enabled(idle && ready, button("Open checkout in browser"))
                .clicked();
            let cancel = ui.add(button("Cancel checkout")).clicked();
            cancel
                .then_some(Action::Cancel)
                .or(open.then_some(Action::Open))
        })
        .inner
    }
}

#[cfg(test)]
mod tests;
