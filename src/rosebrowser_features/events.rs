use std::{
    cmp::Reverse,
    time::{Duration, Instant},
};

use bevy::prelude::{EventReader, Local, Query, Res, ResMut, With};
use bevy_egui::{egui, EguiContexts};
use chrono::{DateTime, Datelike, Local as LocalTime, Months, NaiveDate, Utc};
use rose_data::{
    CalendarEventData, EventCalendarDatabase, RoulettePrize, RoulettePrizeKind, ROULETTE_REEL_COUNT,
};
use rose_game_common::{
    components::CharacterInfo,
    messages::{
        client::ClientMessage,
        server::{DailyRouletteError, ServerMessage},
    },
};
use rose_network_common::{Packet, PacketReader};
use rose_network_irose::{
    game_client_packets::{PacketClientDailyRoulette, PacketClientFactionWarQuit},
    game_server_packets::ServerPackets,
};
use tokio::sync::mpsc::WeakUnboundedSender;

use super::RoseBrowserEvent;
#[cfg(feature = "rmlui")]
use crate::rmlui::RmlUiPort;
use crate::{components::PlayerCharacter, resources::GameConnection, ui::UiStateWindows};

#[cfg(feature = "rmlui")]
mod rml;

pub(super) fn encode_client(message: &ClientMessage) -> Option<Packet> {
    Some(match message {
        ClientMessage::DailyRouletteStatusRequest => {
            (&PacketClientDailyRoulette::StatusRequest).into()
        }
        ClientMessage::DailyRouletteSpin => (&PacketClientDailyRoulette::Spin).into(),
        ClientMessage::FactionWarQuit => (&PacketClientFactionWarQuit).into(),
        _ => return None,
    })
}

pub(super) fn decode_server(packet: &Packet) -> anyhow::Result<Option<ServerMessage>> {
    let mut reader = PacketReader::from(packet);
    Ok(Some(match packet.command {
        command if command == ServerPackets::EventCalendar as u16 => read_calendar(&mut reader)?,
        command if command == ServerPackets::DailyRoulette as u16 => read_roulette(&mut reader)?,
        command if command == ServerPackets::FactionWarScoreboard as u16 => {
            read_scoreboard(&mut reader)?
        }
        _ => return Ok(None),
    }))
}

pub(super) fn is_message(message: &ServerMessage) -> bool {
    matches!(
        message,
        ServerMessage::EventCalendar { .. }
            | ServerMessage::DailyRouletteStatus { .. }
            | ServerMessage::DailyRouletteResult { .. }
            | ServerMessage::DailyRouletteError { .. }
            | ServerMessage::FactionWarScoreboard { .. }
    )
}

// The corresponding PacketServer* types in the fork only implement writing.
fn read_calendar(reader: &mut PacketReader<'_>) -> anyhow::Result<ServerMessage> {
    let timezone = reader.read_null_terminated_utf8()?.to_owned();
    let utc_offset_minutes = i32::from(reader.read_i16()?);
    let european_summer_time = reader.read_u8()? != 0;
    let window_count = reader.read_u8()?;
    let start_minutes = (0..window_count)
        .map(|_| reader.read_u16().map(u32::from))
        .collect::<Result<Vec<_>, _>>()?;
    let duration_minutes = u32::from(reader.read_u16()?);
    let anchor_date = rose_data::format_date(i64::from(reader.read_i32()?));
    let event_count = reader.read_u8()?;
    let mut events = Vec::with_capacity(event_count.into());
    for _ in 0..event_count {
        events.push(CalendarEventData {
            key: reader.read_null_terminated_utf8()?.to_owned(),
            title: reader.read_null_terminated_utf8()?.to_owned(),
            description: reader.read_null_terminated_utf8()?.to_owned(),
            // Effect settings are not on the wire and are not applied by this UI.
            xp_rate_percent: 100,
            craft_rate_percent: 100,
            crafted_option_rolls: 1,
            drop_rolls: 1,
            rare_drop_reroll_percent: 0,
            rare_bonus_drop_percent: 100,
        });
    }
    let active_index = usize::from(reader.read_u8()?);
    let seconds_left = reader.read_u32()?;
    let active = (active_index < events.len()).then_some((active_index, seconds_left));
    let craft_rate = i32::from(reader.read_u16()?);
    Ok(ServerMessage::EventCalendar {
        calendar: EventCalendarDatabase {
            timezone,
            utc_offset_minutes,
            european_summer_time,
            start_minutes,
            duration_minutes,
            anchor_date,
            events,
        },
        active,
        craft_rate,
    })
}

fn read_roulette_prize(reader: &mut PacketReader<'_>) -> anyhow::Result<Option<RoulettePrize>> {
    let symbol = reader.read_u8()?;
    let count = reader.read_u8()?;
    let amount = reader.read_u32()?;
    let kind = match symbol {
        0 => RoulettePrizeKind::Zuly,
        1 => RoulettePrizeKind::MallPoints,
        2 => RoulettePrizeKind::UnionPoints,
        u8::MAX => return Ok(None),
        _ => anyhow::bail!("unknown daily roulette prize symbol {symbol}"),
    };
    Ok(Some(RoulettePrize {
        kind,
        count,
        amount,
        weight: 0, // Not sent by the server.
    }))
}

fn read_roulette(reader: &mut PacketReader<'_>) -> anyhow::Result<ServerMessage> {
    Ok(match reader.read_u8()? {
        0 => {
            let available = reader.read_u8()? != 0;
            let seconds_until_reset = reader.read_u32()?;
            let union_eligible = reader.read_u8()? != 0;
            let count = reader.read_u8()?;
            let mut prizes = Vec::with_capacity(count.into());
            for _ in 0..count {
                prizes.push(read_roulette_prize(reader)?.ok_or_else(|| {
                    anyhow::anyhow!("no-prize marker in the daily roulette paytable")
                })?);
            }
            ServerMessage::DailyRouletteStatus {
                available,
                seconds_until_reset,
                union_eligible,
                prizes,
            }
        }
        1 => ServerMessage::DailyRouletteResult {
            reels: reader
                .read_fixed_length_bytes(ROULETTE_REEL_COUNT)?
                .try_into()?,
            prize: read_roulette_prize(reader)?,
            seconds_until_reset: reader.read_u32()?,
            mall_points: reader.read_i64()?,
        },
        2 => ServerMessage::DailyRouletteError {
            error: match reader.read_u8()? {
                1 => DailyRouletteError::AlreadySpun,
                2 => DailyRouletteError::Closed,
                3 => DailyRouletteError::Failed,
                code => anyhow::bail!("unknown daily roulette error {code}"),
            },
            seconds_until_reset: reader.read_u32()?,
        },
        sub => anyhow::bail!("unknown daily roulette subcommand {sub}"),
    })
}

fn read_scoreboard(reader: &mut PacketReader<'_>) -> anyhow::Result<ServerMessage> {
    let winning_side = reader.read_u8()?;
    let score_a = reader.read_u32()?;
    let score_b = reader.read_u32()?;
    let auto_quit_seconds = reader.read_u32()?;
    let count = reader.read_u16()?;
    let mut entries = Vec::new();
    for _ in 0..count {
        entries.push((
            reader.read_null_terminated_utf8()?.to_owned(),
            reader.read_u8()?,
            reader.read_u32()?,
            reader.read_u32()?,
        ));
    }
    Ok(ServerMessage::FactionWarScoreboard {
        winning_side,
        score_a,
        score_b,
        auto_quit_seconds,
        entries,
    })
}

#[derive(Default)]
pub(super) struct EventUiState {
    connection: Option<WeakUnboundedSender<ClientMessage>>,
    calendar: Option<CalendarState>,
    shown_month: Option<NaiveDate>,
    #[cfg(feature = "rmlui")]
    selected_day: Option<i64>,
    roulette: RouletteState,
    scoreboard: Option<Scoreboard>,
}

pub(super) fn ui_system(
    mut events: EventReader<RoseBrowserEvent>,
    mut windows: ResMut<UiStateWindows>,
    mut state: Local<EventUiState>,
    mut egui: EguiContexts,
    connection: Option<Res<GameConnection>>,
    player: Query<&CharacterInfo, With<PlayerCharacter>>,
    #[cfg(feature = "rmlui")] mut rml_port: Option<ResMut<RmlUiPort>>,
) {
    let Some(connection) = connection else {
        #[cfg(feature = "rmlui")]
        if let Some(port) = rml_port.as_deref_mut() {
            rml::hide_panels(port);
        }
        events.clear();
        *state = EventUiState::default();
        return;
    };
    let tx = &connection.client_message_tx;
    if !state
        .connection
        .as_ref()
        .and_then(WeakUnboundedSender::upgrade)
        .is_some_and(|previous| previous.same_channel(tx))
    {
        // Calendar and roulette snapshots belong to the game connection, not the app lifetime.
        #[cfg(feature = "rmlui")]
        if let Some(port) = rml_port.as_deref_mut() {
            rml::hide_panels(port);
        }
        *state = EventUiState {
            connection: Some(tx.downgrade()),
            ..Default::default()
        };
    }

    let now = Instant::now();
    #[cfg(feature = "rmlui")]
    let roulette_input = rml::RouletteInput::new(&state.roulette, windows.roulette_open, now);
    for event in events.iter() {
        match &event.0 {
            ServerMessage::EventCalendar {
                calendar, active, ..
            } => {
                state.calendar = Some(CalendarState {
                    calendar: calendar.clone(),
                    active: active
                        .map(|(index, seconds)| (index, now + Duration::from_secs(seconds.into()))),
                });
            }
            ServerMessage::DailyRouletteResult { .. } => {
                state.roulette.receive(&event.0, now);
                windows.roulette_open = true;
                state.roulette.was_open = true;
            }
            ServerMessage::DailyRouletteStatus { .. }
            | ServerMessage::DailyRouletteError { .. } => {
                state.roulette.receive(&event.0, now);
            }
            ServerMessage::FactionWarScoreboard {
                winning_side,
                score_a,
                score_b,
                auto_quit_seconds,
                entries,
            } => {
                state.scoreboard = Some(Scoreboard::new(
                    *winning_side,
                    *score_a,
                    *score_b,
                    now + Duration::from_secs((*auto_quit_seconds).into()),
                    entries.clone(),
                ));
            }
            _ => {}
        }
    }

    let state = &mut *state;
    state
        .roulette
        .refresh_if_needed(&connection, now, windows.roulette_open);

    #[cfg(feature = "rmlui")]
    let (calendar_rml, roulette_rml) = rml_port.as_deref_mut().map_or((false, false), |port| {
        rml::present(port, &mut windows, state, &connection, now, roulette_input)
    });
    #[cfg(not(feature = "rmlui"))]
    let (calendar_rml, roulette_rml) = (false, false);

    if windows.calendar_open && !calendar_rml {
        egui::Window::new("Event Calendar")
            .open(&mut windows.calendar_open)
            .collapsible(false)
            .default_width(590.0)
            .show(egui.ctx_mut(), |ui| {
                show_calendar(ui, state.calendar.as_ref(), &mut state.shown_month, now);
            });
    }
    if !windows.calendar_open {
        state.shown_month = None;
        #[cfg(feature = "rmlui")]
        {
            state.selected_day = None;
        }
    }

    let roulette = &mut state.roulette;
    if windows.roulette_open && !roulette_rml {
        egui::Window::new("Daily Roulette")
            .open(&mut windows.roulette_open)
            .collapsible(false)
            .default_width(420.0)
            .show(egui.ctx_mut(), |ui| roulette.show(ui, &connection, now));
    }
    roulette.was_open = windows.roulette_open;

    if let Some(board) = &state.scoreboard {
        let own_name = player
            .get_single()
            .ok()
            .map(|character| character.name.as_str());
        if now >= board.deadline
            || (board.show(egui.ctx_mut(), own_name, now)
                && tx.send(ClientMessage::FactionWarQuit).is_ok())
        {
            state.scoreboard = None;
        }
    }
}

const DAY_SECONDS: i64 = 86_400;

struct CalendarState {
    calendar: EventCalendarDatabase,
    active: Option<(usize, Instant)>,
}

impl CalendarState {
    fn running(&self, now: Instant) -> Option<(usize, u64)> {
        let (index, deadline) = self.active?;
        (now < deadline && index < self.calendar.events.len())
            .then(|| (index, seconds_left(deadline, now)))
    }
}

fn all_day(calendar: &EventCalendarDatabase) -> bool {
    calendar.start_minutes == [0] && calendar.duration_minutes == 1440
}

fn midnight_utc(calendar: &EventCalendarDatabase, day: i64) -> i64 {
    let local = day * DAY_SECONDS;
    let standard_utc = local - i64::from(calendar.utc_offset_minutes) * 60;
    local - calendar.utc_offset_seconds(standard_utc)
}

fn scheduled_starts(calendar: &EventCalendarDatabase, day: i64) -> Vec<i64> {
    if all_day(calendar) {
        return vec![midnight_utc(calendar, day)];
    }
    let base_offset = i64::from(calendar.utc_offset_minutes) * 60;
    let mut starts = Vec::new();
    for &minutes in &calendar.start_minutes {
        let local = day * DAY_SECONDS + i64::from(minutes) * 60;
        let standard_utc = local - base_offset;
        // A skipped wall-clock start has no exact match; a repeated time has two.
        // Only the packet tells us what's actually running.
        for utc in [standard_utc - 3600, standard_utc] {
            if utc + calendar.utc_offset_seconds(utc) == local {
                starts.push(utc);
            }
        }
    }
    starts.sort_unstable();
    starts
}

fn local_time(utc: i64) -> String {
    DateTime::from_timestamp(utc, 0).map_or_else(
        || "—".to_owned(),
        |time| {
            time.with_timezone(&LocalTime)
                .format("%Y-%m-%d %H:%M %Z")
                .to_string()
        },
    )
}

const WEEKDAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
const CALENDAR_UNAVAILABLE: &str = "No event calendar received from this server.";

#[derive(Clone, Copy)]
enum CalendarMonthStep {
    Previous,
    Next,
}

impl CalendarMonthStep {
    fn apply(self, month: NaiveDate) -> Option<NaiveDate> {
        match self {
            Self::Previous => month.checked_sub_months(Months::new(1)),
            Self::Next => month.checked_add_months(Months::new(1)),
        }
    }
}

struct CalendarView<'a> {
    calendar: &'a EventCalendarDatabase,
    utc: i64,
    today: i64,
    current_month: NaiveDate,
    running: Option<(usize, u64)>,
}

impl<'a> CalendarView<'a> {
    fn new(state: Option<&'a CalendarState>, now: Instant, utc: i64) -> Option<Self> {
        let state = state.filter(|state| state.calendar.is_enabled())?;
        let calendar = &state.calendar;
        let today = calendar.local_day(utc);
        Some(Self {
            calendar,
            utc,
            today,
            current_month: DateTime::from_timestamp(today * DAY_SECONDS, 0)?
                .date_naive()
                .with_day(1)?,
            running: state.running(now),
        })
    }

    fn status(&self) -> Option<String> {
        let calendar = self.calendar;
        if let Some((index, left)) = self.running {
            return Some(format!(
                "Now: {} ({} left)",
                calendar.events[index].title,
                clock(left)
            ));
        }
        let (start, index) = ((self.today - 1)..=(self.today + 2))
            .filter_map(|day| {
                let index = calendar.event_index_for_day(day)?;
                let start = scheduled_starts(calendar, day)
                    .into_iter()
                    .find(|&start| start > self.utc)?;
                Some((start, index))
            })
            .min()?;
        Some(format!(
            "Next scheduled: {} — {} (in {})",
            calendar.events[index].title,
            local_time(start),
            clock((start - self.utc) as u64)
        ))
    }

    fn schedule(&self) -> String {
        let calendar = self.calendar;
        let zone = if calendar.timezone.is_empty() {
            String::new()
        } else {
            format!(" ({})", calendar.timezone)
        };
        if all_day(calendar) {
            format!("Each day's event: midnight to midnight{zone}.")
        } else {
            let starts = calendar
                .start_minutes
                .iter()
                .map(|minute| format!("{:02}:{:02}", minute / 60, minute % 60))
                .collect::<Vec<_>>()
                .join(", ");
            format!(
                "Daily at {starts}{zone}, {} min each.",
                calendar.duration_minutes
            )
        }
    }

    fn day_schedule(&self, day: i64) -> Vec<String> {
        if all_day(self.calendar) {
            // Convert both midnights independently: DST days last 23/25 hours.
            return vec![format!(
                "{} → {}",
                local_time(midnight_utc(self.calendar, day)),
                local_time(midnight_utc(self.calendar, day + 1))
            )];
        }
        let starts = scheduled_starts(self.calendar, day);
        if starts.is_empty() {
            return vec!["No scheduled start at the clock change.".to_owned()];
        }
        starts.into_iter().map(local_time).collect()
    }

    fn running_on_day(&self, day: i64, index: usize) -> Option<u64> {
        self.running
            .filter(|(active, _)| day == self.today && *active == index)
            .map(|(_, left)| left)
    }
}

fn month_days(month: NaiveDate) -> impl Iterator<Item = (NaiveDate, i64)> {
    let epoch = NaiveDate::from_ymd_opt(1970, 1, 1).unwrap();
    month
        .iter_days()
        .take_while(move |date| date.month() == month.month())
        .map(move |date| (date, date.signed_duration_since(epoch).num_days()))
}

fn show_calendar(
    ui: &mut egui::Ui,
    state: Option<&CalendarState>,
    shown_month: &mut Option<NaiveDate>,
    now: Instant,
) {
    let Some(view) = CalendarView::new(state, now, Utc::now().timestamp()) else {
        ui.label(CALENDAR_UNAVAILABLE);
        return;
    };
    let month = shown_month.unwrap_or(view.current_month);
    ui.horizontal(|ui| {
        if ui.button("‹").on_hover_text("Previous month").clicked() {
            *shown_month = CalendarMonthStep::Previous.apply(month);
        }
        ui.heading(month.format("%B %Y").to_string());
        if ui.button("›").on_hover_text("Next month").clicked() {
            *shown_month = CalendarMonthStep::Next.apply(month);
        }
    });
    let month = shown_month.unwrap_or(view.current_month);

    if let Some(status) = view.status() {
        if view.running.is_some() {
            ui.strong(status);
        } else {
            ui.label(status);
        }
    }
    ui.label(view.schedule());
    ui.separator();

    egui::Grid::new("event_calendar_days")
        .num_columns(7)
        .show(ui, |ui| {
            for weekday in WEEKDAYS {
                ui.strong(weekday);
            }
            ui.end_row();
            for _ in 0..month.weekday().num_days_from_monday() {
                ui.label("");
            }
            for (date, day) in month_days(month) {
                if let Some(index) = view.calendar.event_index_for_day(day) {
                    let event = &view.calendar.events[index];
                    let mut text = egui::RichText::new(format!("{}\n{}", date.day(), event.title));
                    if day == view.today {
                        text = text.strong().underline();
                    } else if day < view.today {
                        text = text.weak();
                    }
                    ui.add_sized([78.0, 42.0], egui::Label::new(text).wrap(true))
                        .on_hover_ui(|ui| {
                            ui.strong(&event.title);
                            if !event.description.is_empty() {
                                ui.label(&event.description);
                            }
                            ui.label("Schedule (your time):");
                            for line in view.day_schedule(day) {
                                ui.label(line);
                            }
                            if let Some(left) = view.running_on_day(day, index) {
                                ui.strong(format!("Running now, {} left.", clock(left)));
                            }
                        });
                }
                if date.weekday() == chrono::Weekday::Sun {
                    ui.end_row();
                }
            }
        });
    ui.ctx().request_repaint_after(Duration::from_secs(1));
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RouletteRequest {
    Status,
    Spin,
}

struct SpinResult {
    reels: [u8; ROULETTE_REEL_COUNT],
    prize: Option<RoulettePrize>,
    mall_points: i64,
    #[cfg(feature = "rmlui")]
    roll: rml::RouletteRoll,
}

impl SpinResult {
    fn winning_reel(&self, index: usize) -> bool {
        self.prize
            .is_some_and(|prize| index < usize::from(prize.count))
    }

    fn jackpot(&self) -> bool {
        self.prize
            .is_some_and(|prize| usize::from(prize.count) == ROULETTE_REEL_COUNT)
    }

    fn outcome(&self) -> String {
        match self.prize {
            Some(prize) => {
                let prefix = if self.jackpot() { "JACKPOT! " } else { "" };
                format!("{prefix}You won {}!", prize_text(prize))
            }
            None => "No prize this time.".to_owned(),
        }
    }

    fn balance(&self) -> String {
        format!("Item Mall balance after the spin: {}", self.mall_points)
    }
}

#[derive(Default)]
struct RouletteState {
    available: bool,
    reset_at: Option<Instant>,
    union_eligible: bool,
    prizes: Vec<RoulettePrize>,
    pending: Option<(RouletteRequest, Instant)>, // request and send time
    result: Option<SpinResult>,
    notice: Option<&'static str>,
    was_open: bool,
}

impl RouletteState {
    fn set_status(&mut self, now: Instant, available: bool, seconds_until_reset: u32) {
        self.available = available;
        // The fork normally sends at least one second. Bound refresh frequency even at zero.
        self.reset_at = Some(now + Duration::from_secs(seconds_until_reset.max(1).into()));
    }

    fn receive(&mut self, message: &ServerMessage, now: Instant) {
        match message {
            ServerMessage::DailyRouletteStatus {
                available,
                seconds_until_reset,
                union_eligible,
                prizes,
            } => {
                self.set_status(now, *available, *seconds_until_reset);
                self.union_eligible = *union_eligible;
                self.prizes.clone_from(prizes);
                self.prizes
                    .sort_by_key(|prize| (prize.kind.symbol(), Reverse(prize.count)));
                if !matches!(self.pending, Some((RouletteRequest::Spin, _))) {
                    self.pending = None;
                    self.notice = None;
                }
            }
            ServerMessage::DailyRouletteResult {
                reels,
                prize,
                seconds_until_reset,
                mall_points,
            } => {
                self.set_status(now, false, *seconds_until_reset);
                self.result = Some(SpinResult {
                    reels: *reels,
                    prize: *prize,
                    mall_points: *mall_points,
                    #[cfg(feature = "rmlui")]
                    roll: rml::RouletteRoll::new(
                        self.pending_spin_started_at().unwrap_or(now),
                        now,
                    ),
                });
                self.pending = None;
                self.notice = None;
            }
            ServerMessage::DailyRouletteError {
                error,
                seconds_until_reset,
            } => {
                self.pending = None;
                self.notice = Some(match error {
                    DailyRouletteError::AlreadySpun => {
                        self.set_status(now, false, *seconds_until_reset);
                        "Already spun today on this account."
                    }
                    DailyRouletteError::Closed => {
                        self.available = false;
                        self.reset_at = None;
                        self.prizes.clear();
                        "The roulette is closed."
                    }
                    DailyRouletteError::Failed => "The spin failed; nothing was spent.",
                });
            }
            _ => {}
        }
    }

    fn can_spin(&self, now: Instant) -> bool {
        self.available && self.pending.is_none() && self.reset_at.is_some_and(|reset| now < reset)
    }

    #[cfg(feature = "rmlui")]
    fn pending_spin_started_at(&self) -> Option<Instant> {
        let (request, sent_at) = self.pending?;
        (request == RouletteRequest::Spin).then_some(sent_at)
    }

    fn request(&mut self, connection: &GameConnection, now: Instant, request: RouletteRequest) {
        if self.pending.is_some() || (request == RouletteRequest::Spin && !self.can_spin(now)) {
            return;
        }
        let message = match request {
            RouletteRequest::Status => ClientMessage::DailyRouletteStatusRequest,
            RouletteRequest::Spin => {
                self.result = None;
                self.notice = None;
                ClientMessage::DailyRouletteSpin
            }
        };
        if connection.client_message_tx.send(message).is_ok() {
            self.pending = Some((request, now));
        } else {
            self.available = false;
            self.notice = Some("The game connection is closed.");
        }
    }

    fn refresh_if_needed(&mut self, connection: &GameConnection, now: Instant, open: bool) {
        let mut refresh = !self.was_open;
        if let Some((request, sent_at)) = self.pending {
            if now.saturating_duration_since(sent_at) >= Duration::from_secs(10) {
                self.pending = None;
                self.available = false;
                self.notice = Some("No answer from the server.");
                // A missing result might still have been paid. Check instead of resending the spin.
                refresh |= request == RouletteRequest::Spin;
            }
        }
        if self.pending.is_none() && self.reset_at.is_some_and(|reset| now >= reset) {
            self.available = false;
            self.reset_at = None;
            refresh = true;
        }
        if open && refresh {
            self.request(connection, now, RouletteRequest::Status);
        }
    }

    fn status_text(&self, now: Instant) -> Option<String> {
        match self.pending.map(|(request, _)| request) {
            Some(RouletteRequest::Status) => Some("Checking availability…".to_owned()),
            Some(RouletteRequest::Spin) => Some("Waiting for the spin result…".to_owned()),
            None if self.can_spin(now) => Some("Your free spin is ready!".to_owned()),
            None => self
                .reset_at
                .map(|reset| format!("Daily reset in {}", clock(seconds_left(reset, now)))),
        }
    }

    fn prize_locked(&self, prize: RoulettePrize) -> bool {
        prize.kind == RoulettePrizeKind::UnionPoints && !self.union_eligible
    }

    fn show(&mut self, ui: &mut egui::Ui, connection: &GameConnection, now: Instant) {
        ui.horizontal(|ui| {
            for index in 0..ROULETTE_REEL_COUNT {
                let mut label = egui::RichText::new(
                    self.result
                        .as_ref()
                        .map_or("—", |result| symbol_name(result.reels[index])),
                );
                if self
                    .result
                    .as_ref()
                    .is_some_and(|result| result.winning_reel(index))
                {
                    label = label.strong().underline();
                }
                ui.add_sized([96.0, 40.0], egui::Label::new(label).wrap(true));
            }
        });
        if let Some(result) = &self.result {
            if result.prize.is_some() {
                ui.strong(result.outcome());
            } else {
                ui.label(result.outcome());
            }
            ui.label(result.balance());
        }
        if let Some(notice) = self.notice {
            ui.label(notice);
        }
        if let Some(status) = self.status_text(now) {
            if self.can_spin(now) {
                ui.strong(status);
            } else {
                ui.label(status);
            }
        }
        ui.horizontal(|ui| {
            if ui
                .add_enabled(self.can_spin(now), egui::Button::new("Spin!"))
                .clicked()
            {
                self.request(connection, now, RouletteRequest::Spin);
            }
            if ui
                .add_enabled(self.pending.is_none(), egui::Button::new("Refresh status"))
                .clicked()
            {
                self.request(connection, now, RouletteRequest::Status);
            }
        });
        if !self.prizes.is_empty() {
            ui.separator();
            ui.strong("Paytable — identical symbols from the left");
            for &prize in &self.prizes {
                let label = format!(
                    "{} × {} — {}",
                    prize.count,
                    symbol_name(prize.kind.symbol()),
                    prize_text(prize)
                );
                ui.add_enabled(!self.prize_locked(prize), egui::Label::new(label))
                    .on_disabled_hover_text("Join a union to win union points.");
            }
            if self.prizes.iter().any(|&prize| self.prize_locked(prize)) {
                ui.label("Join a union to win union points.");
            }
        }
        ui.ctx().request_repaint_after(Duration::from_secs(1));
    }
}

fn symbol_name(symbol: u8) -> &'static str {
    [
        "Zuly",
        "Item Mall Points",
        "Union Points",
        "Jelly Bean",
        "Moon",
        "Rose",
    ]
    .get(usize::from(symbol))
    .copied()
    .unwrap_or("?")
}

fn prize_text(prize: RoulettePrize) -> String {
    let unit = match (prize.kind, prize.amount) {
        (RoulettePrizeKind::MallPoints, 1) => "Item Mall Point",
        (RoulettePrizeKind::UnionPoints, 1) => "Union Point",
        _ => symbol_name(prize.kind.symbol()),
    };
    format!("{} {unit}", prize.amount)
}

fn seconds_left(deadline: Instant, now: Instant) -> u64 {
    let left = deadline.saturating_duration_since(now);
    left.as_secs() + u64::from(left.subsec_nanos() != 0)
}

fn clock(seconds: u64) -> String {
    if seconds >= 3600 {
        format!(
            "{}:{:02}:{:02}",
            seconds / 3600,
            seconds / 60 % 60,
            seconds % 60
        )
    } else {
        format!("{}:{:02}", seconds / 60, seconds % 60)
    }
}

struct Scoreboard {
    winning_side: u8,
    score_a: u32,
    score_b: u32,
    deadline: Instant,
    entries: Vec<(String, u8, u32, u32)>,
}

impl Scoreboard {
    fn new(
        winning_side: u8,
        score_a: u32,
        score_b: u32,
        deadline: Instant,
        mut entries: Vec<(String, u8, u32, u32)>,
    ) -> Self {
        entries.sort_by_key(|(_, _, kills, deaths)| (Reverse(*kills), *deaths));
        Self {
            winning_side,
            score_a,
            score_b,
            deadline,
            entries,
        }
    }

    fn show(&self, ctx: &egui::Context, own_name: Option<&str>, now: Instant) -> bool {
        let mut quit = false;
        egui::Window::new("Faction War Results")
            .collapsible(false)
            .show(ctx, |ui| {
                ui.heading(format!(
                    "{} won the battle!",
                    faction_name(self.winning_side).unwrap_or("Nobody")
                ));
                ui.label(format!(
                    "Junon Order: {}   ·   Righteous Crusaders: {}",
                    self.score_a, self.score_b
                ));
                ui.separator();
                egui::ScrollArea::vertical()
                    .max_height(280.0)
                    .show(ui, |ui| {
                        egui::Grid::new("faction_war_entries")
                            .striped(true)
                            .show(ui, |ui| {
                                for title in ["Player", "Alliance", "Kills", "Deaths"] {
                                    ui.strong(title);
                                }
                                ui.end_row();
                                for (name, side, kills, deaths) in &self.entries {
                                    let label = egui::RichText::new(name);
                                    ui.label(if own_name == Some(name.as_str()) {
                                        label.strong()
                                    } else {
                                        label
                                    });
                                    ui.label(faction_name(*side).unwrap_or("—"));
                                    ui.label(kills.to_string());
                                    ui.label(deaths.to_string());
                                    ui.end_row();
                                }
                            });
                    });
                ui.separator();
                ui.horizontal(|ui| {
                    ui.label(format!(
                        "Leaving in {}",
                        clock(seconds_left(self.deadline, now))
                    ));
                    quit = ui.button("Quit").clicked();
                });
            });
        // The deadline only hides the UI. Rewards and teleport are the server's job.
        ctx.request_repaint_after(Duration::from_secs(1));
        quit
    }
}

fn faction_name(side: u8) -> Option<&'static str> {
    match side {
        0 => Some("Junon Order"),
        1 => Some("Righteous Crusaders"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use rose_network_common::PacketWriter;
    use rose_network_irose::game_server_packets::{
        PacketServerDailyRoulette, PacketServerEventCalendar, PacketServerFactionWarScoreboard,
        PacketServerFactionWarScoreboardEntry,
    };

    fn decode(packet: &Packet) -> ServerMessage {
        let message = decode_server(packet).unwrap().unwrap();
        assert!(is_message(&message));
        message
    }

    fn assert_truncated(packet: &Packet) {
        for len in 0..packet.data.len() {
            let truncated = Packet {
                command: packet.command,
                data: packet.data.slice(..len),
            };
            assert!(
                decode_server(&truncated).is_err(),
                "accepted {len} bytes of {packet:?}"
            );
        }
    }

    fn calendar() -> EventCalendarDatabase {
        serde_json::from_str(
            r#"{
            "timezone": "Europe/Paris", "utc_offset_minutes": 60, "european_summer_time": true,
            "start_minutes": [0], "duration_minutes": 1440, "anchor_date": "2026-10-09",
            "events": [{"key": "xp", "title": "Double XP", "description": "XP doublée"},
                       {"key": "drops", "title": "Double Drops"}]
        }"#,
        )
        .unwrap()
    }

    fn prize(kind: RoulettePrizeKind, count: u8, amount: u32) -> RoulettePrize {
        RoulettePrize {
            kind,
            count,
            amount,
            weight: 0,
        }
    }

    #[test]
    fn client_actions_use_fork_opcodes() {
        for (message, command, payload) in [
            (ClientMessage::DailyRouletteStatusRequest, 0x72d, &[0][..]),
            (ClientMessage::DailyRouletteSpin, 0x72d, &[1][..]),
            (ClientMessage::FactionWarQuit, 0x728, &[][..]),
        ] {
            let packet = encode_client(&message).unwrap();
            assert_eq!(packet.command, command);
            assert_eq!(&packet.data[..], payload);
        }
        assert!(encode_client(&ClientMessage::MallListRequest).is_none());
        assert!(decode_server(&PacketWriter::new(0x700).into())
            .unwrap()
            .is_none());
    }

    #[test]
    fn calendar_decodes_schedule_active_and_craft_rate() {
        let mut data = calendar();
        data.anchor_date = "1969-12-31".to_owned();
        data.utc_offset_minutes = -180;
        let packet = Packet::from(&PacketServerEventCalendar {
            calendar: &data,
            active: Some((1, 3000)),
            craft_rate: 120,
        });
        assert_eq!(packet.command, 0x72c);
        let ServerMessage::EventCalendar {
            calendar,
            active,
            craft_rate,
        } = decode(&packet)
        else {
            panic!("expected calendar")
        };
        assert_eq!(calendar.timezone, "Europe/Paris");
        assert_eq!(calendar.utc_offset_minutes, -180);
        assert!(calendar.european_summer_time);
        assert_eq!(calendar.start_minutes, [0]);
        assert_eq!(calendar.duration_minutes, 1440);
        assert_eq!(calendar.anchor_day(), Some(-1));
        assert_eq!(calendar.event_index_for_day(-2), Some(1));
        assert_eq!(calendar.events[0].description, "XP doublée");
        assert_eq!(active, Some((1, 3000)));
        assert_eq!(craft_rate, 120);
        assert_truncated(&packet);
        assert!(matches!(
            decode(&Packet::from(&PacketServerEventCalendar {
                calendar: &data,
                active: None,
                craft_rate: 100
            })),
            ServerMessage::EventCalendar { active: None, .. }
        ));
    }

    #[test]
    fn calendar_uses_server_activity_and_dst_midnights() {
        let calendar = calendar();
        for (month, day, hours) in [(3, 29, 23), (10, 25, 25)] {
            let utc = Utc
                .with_ymd_and_hms(2026, month, day, 12, 0, 0)
                .unwrap()
                .timestamp();
            let day = calendar.local_day(utc);
            let start = midnight_utc(&calendar, day);
            let end = midnight_utc(&calendar, day + 1);
            assert_eq!(scheduled_starts(&calendar, day), [start]);
            assert_eq!(end - start, hours * 3600);
            assert_eq!(calendar.window_at(start).unwrap().ends_at, end);
        }
        let now = Instant::now();
        let deadline = now + Duration::from_secs(5);
        let state = CalendarState {
            calendar,
            active: Some((1, deadline)),
        };
        assert_eq!(state.running(now), Some((1, 5)));
        assert_eq!(state.running(deadline), None);
    }

    #[test]
    fn projected_starts_follow_the_server_wall_clock_at_dst() {
        let mut calendar = calendar();
        calendar.start_minutes = vec![120];
        calendar.duration_minutes = 60;
        let day = |month, day| {
            Utc.with_ymd_and_hms(2026, month, day, 0, 0, 0)
                .unwrap()
                .timestamp()
                / DAY_SECONDS
        };
        assert!(scheduled_starts(&calendar, day(3, 29)).is_empty());
        let autumn = day(10, 25) * DAY_SECONDS;
        assert_eq!(
            scheduled_starts(&calendar, day(10, 25)),
            [autumn, autumn + 3600]
        );
    }

    #[test]
    fn roulette_decodes_paytable_result_and_loss_without_recalculating() {
        let prizes = [
            prize(RoulettePrizeKind::Zuly, 4, 100_000),
            prize(RoulettePrizeKind::UnionPoints, 2, 5),
        ];
        let status = Packet::from(&PacketServerDailyRoulette::Status {
            available: true,
            union_eligible: false,
            seconds_until_reset: 3600,
            prizes: &prizes,
        });
        assert_eq!(status.command, 0x72d);
        assert!(
            matches!(decode(&status), ServerMessage::DailyRouletteStatus { available: true, union_eligible: false, seconds_until_reset: 3600, prizes: decoded } if decoded == prizes)
        );
        assert_truncated(&status);

        let award = prize(RoulettePrizeKind::MallPoints, 3, 10);
        for prize in [Some(award), None] {
            // The reels look like a win in both cases; only the server's prize matters.
            let result = Packet::from(&PacketServerDailyRoulette::Result {
                reels: [1, 1, 1, 4],
                prize,
                seconds_until_reset: 86_399,
                mall_points: -1234,
            });
            assert!(
                matches!(decode(&result), ServerMessage::DailyRouletteResult { reels: [1, 1, 1, 4], prize: decoded, seconds_until_reset: 86_399, mall_points: -1234 } if decoded == prize)
            );
            assert_truncated(&result);
        }
        for error in [
            DailyRouletteError::AlreadySpun,
            DailyRouletteError::Closed,
            DailyRouletteError::Failed,
        ] {
            let packet = Packet::from(&PacketServerDailyRoulette::Error {
                error,
                seconds_until_reset: 600,
            });
            assert!(
                matches!(decode(&packet), ServerMessage::DailyRouletteError { error: decoded, seconds_until_reset: 600 } if decoded == error)
            );
        }
        let mut unsupported = PacketWriter::new(0x72d);
        unsupported.write_u8(3);
        assert!(decode_server(&unsupported.into()).is_err());
    }

    #[test]
    fn roulette_requests_status_on_open_and_reset_and_sends_only_one_spin() {
        let (client_message_tx, mut outgoing) = tokio::sync::mpsc::unbounded_channel();
        let connection = GameConnection {
            client_message_tx,
            server_message_rx: crossbeam_channel::unbounded().1,
        };
        let now = Instant::now();
        let mut state = RouletteState::default();
        state.refresh_if_needed(&connection, now, true);
        state.was_open = true;
        assert!(matches!(
            outgoing.try_recv().unwrap(),
            ClientMessage::DailyRouletteStatusRequest
        ));
        assert!(!state.can_spin(now));
        let ready = ServerMessage::DailyRouletteStatus {
            available: true,
            union_eligible: false,
            seconds_until_reset: 60,
            prizes: vec![],
        };
        state.receive(&ready, now);
        assert!(state.can_spin(now));
        state.request(&connection, now, RouletteRequest::Spin);
        state.receive(&ready, now); // A status does not acknowledge the in-flight spin.
        state.request(&connection, now, RouletteRequest::Spin);
        assert!(matches!(
            outgoing.try_recv().unwrap(),
            ClientMessage::DailyRouletteSpin
        ));
        assert!(outgoing.try_recv().is_err());

        state.receive(
            &ServerMessage::DailyRouletteResult {
                reels: [0; ROULETTE_REEL_COUNT],
                prize: None,
                seconds_until_reset: 20,
                mall_points: 500,
            },
            now,
        );
        assert!(state.result.as_ref().unwrap().prize.is_none());
        assert!(!state.can_spin(now));
        let reset = now + Duration::from_secs(20);
        state.refresh_if_needed(&connection, reset, true);
        state.refresh_if_needed(&connection, reset, true);
        assert!(matches!(
            outgoing.try_recv().unwrap(),
            ClientMessage::DailyRouletteStatusRequest
        ));
        assert!(outgoing.try_recv().is_err());
        assert!(!state.can_spin(reset));
        state.receive(&ready, reset);
        assert!(state.can_spin(reset));

        state.request(&connection, reset, RouletteRequest::Spin);
        assert!(matches!(
            outgoing.try_recv().unwrap(),
            ClientMessage::DailyRouletteSpin
        ));
        let timeout = reset + Duration::from_secs(10);
        state.refresh_if_needed(&connection, timeout, true);
        assert!(matches!(
            outgoing.try_recv().unwrap(),
            ClientMessage::DailyRouletteStatusRequest
        ));
        assert!(outgoing.try_recv().is_err());
        assert!(!state.can_spin(timeout));
    }

    #[test]
    fn scoreboard_preserves_server_winner_and_ranks_by_kills_then_deaths() {
        let packet = Packet::from(&PacketServerFactionWarScoreboard {
            winning_side: 1,
            score_a: 21,
            score_b: 3,
            auto_quit_seconds: 45,
            entries: vec![
                PacketServerFactionWarScoreboardEntry {
                    name: "Zoé",
                    side: 0,
                    kills: 12,
                    deaths: 4,
                },
                PacketServerFactionWarScoreboardEntry {
                    name: "Nina",
                    side: 2,
                    kills: 1,
                    deaths: 0,
                },
                PacketServerFactionWarScoreboardEntry {
                    name: "Lia",
                    side: 1,
                    kills: 12,
                    deaths: 3,
                },
            ],
        });
        assert_eq!(packet.command, 0x727);
        let ServerMessage::FactionWarScoreboard {
            winning_side,
            score_a,
            score_b,
            auto_quit_seconds,
            entries,
        } = decode(&packet)
        else {
            panic!("expected scoreboard")
        };
        assert_eq!(
            (winning_side, score_a, score_b, auto_quit_seconds),
            (1, 21, 3, 45)
        );
        assert_eq!(entries[0], ("Zoé".to_owned(), 0, 12, 4));
        let board = Scoreboard::new(winning_side, score_a, score_b, Instant::now(), entries);
        assert_eq!(
            board
                .entries
                .iter()
                .map(|entry| entry.0.as_str())
                .collect::<Vec<_>>(),
            ["Lia", "Zoé", "Nina"]
        );
        assert_eq!(faction_name(board.entries[2].1), None);
        assert_truncated(&packet);
    }
}
