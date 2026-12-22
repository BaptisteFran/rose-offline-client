use std::{fmt::Write, time::Instant};

use chrono::{DateTime, Datelike, NaiveDate, Utc};
use rose_data::{ROULETTE_REEL_COUNT, ROULETTE_SYMBOL_COUNT};

use crate::{
    resources::GameConnection,
    rmlui::{push_escaped_text, Panel, RmlUiPort},
    ui::UiStateWindows,
};

use super::{
    clock, month_days, prize_text, symbol_name, CalendarMonthStep, CalendarView, EventUiState,
    RouletteRequest, RouletteState, CALENDAR_UNAVAILABLE, DAY_SECONDS, WEEKDAYS,
};

const DAY_PREFIX: &str = "event-calendar-day-";
const EVENT_COLORS: [&str; 7] = [
    "#e8b04a", "#5fb3e6", "#b07be8", "#6fcf6f", "#e86a6a", "#e89a5f", "#5fe0c8",
];

pub(super) fn hide_panels(port: &mut RmlUiPort) {
    for panel in [&mut port.event_calendar, &mut port.roulette] {
        panel.visible = false;
        panel.take_clicks();
    }
}

pub(super) fn present(
    port: &mut RmlUiPort,
    windows: &mut UiStateWindows,
    state: &mut EventUiState,
    connection: &GameConnection,
    now: Instant,
    roulette_input: RouletteInput,
) -> (bool, bool) {
    let blocked = port.native_pointer_blocked()
        || port.message_box.visible
        || windows.menu_open
        || windows.settings_open
        || windows.exit_open
        || windows.create_clan_open
        || windows.party_options_open
        || connection.client_message_tx.is_closed();
    draw_calendar(
        &mut port.event_calendar,
        &mut windows.calendar_open,
        state,
        now,
        blocked,
    );
    draw_roulette(
        &mut port.roulette,
        &mut windows.roulette_open,
        &mut state.roulette,
        connection,
        now,
        blocked,
        roulette_input,
    );
    (port.event_calendar.ready, port.roulette.ready)
}

fn begin_panel(panel: &mut Panel, open: bool, blocked: bool) -> Option<Vec<String>> {
    let clicks = panel.take_clicks();
    let was_visible = panel.visible;
    panel.visible = panel.ready && open;
    panel.visible.then(|| {
        if was_visible && !blocked {
            clicks
        } else {
            Vec::new()
        }
    })
}

fn hidden(panel: &mut Panel, id: &str, hidden: bool) {
    panel.set_class(id, "progression-hidden", hidden);
}

fn optional_text(panel: &mut Panel, id: &str, text: Option<impl Into<String>>) {
    hidden(panel, id, text.is_none());
    panel.set_text(id, text.map_or_else(String::new, Into::into));
}

enum CalendarAction {
    Close,
    Month(CalendarMonthStep),
    InspectDay(i64),
}

impl CalendarAction {
    fn from_id(id: &str) -> Option<Self> {
        match id {
            "event-calendar-close" => Some(Self::Close),
            "event-calendar-prev-month" => Some(Self::Month(CalendarMonthStep::Previous)),
            "event-calendar-next-month" => Some(Self::Month(CalendarMonthStep::Next)),
            _ => Some(Self::InspectDay(day_from_id(id)?)),
        }
    }
}

fn day_from_id(id: &str) -> Option<i64> {
    id.strip_prefix(DAY_PREFIX)?.parse().ok()
}

fn date_in_month(month: NaiveDate, day: i64) -> Option<NaiveDate> {
    let date = DateTime::from_timestamp(day.checked_mul(DAY_SECONDS)?, 0)?.date_naive();
    (date.with_day(1) == Some(month)).then_some(date)
}

fn draw_calendar(
    panel: &mut Panel,
    open: &mut bool,
    state: &mut EventUiState,
    now: Instant,
    blocked: bool,
) {
    let Some(clicks) = begin_panel(panel, *open, blocked) else {
        return;
    };
    let action = clicks.iter().find_map(|id| CalendarAction::from_id(id));
    if matches!(action, Some(CalendarAction::Close)) {
        *open = false;
        panel.visible = false;
        return;
    }

    panel.set_text("event-calendar-title", "Event Calendar");
    panel.set_text("event-calendar-close-label", "×");
    let view = CalendarView::new(state.calendar.as_ref(), now, Utc::now().timestamp());
    hidden(panel, "event-calendar-content", view.is_none());
    optional_text(
        panel,
        "event-calendar-empty",
        view.is_none().then_some(CALENDAR_UNAVAILABLE),
    );
    let Some(view) = view else {
        state.selected_day = None;
        return;
    };

    let month = state.shown_month.unwrap_or(view.current_month);
    match action {
        Some(CalendarAction::Month(step)) => {
            state.shown_month = step.apply(month);
            state.selected_day = None;
        }
        Some(CalendarAction::InspectDay(day)) if date_in_month(month, day).is_some() => {
            state.selected_day = Some(day);
        }
        _ => {}
    }
    let month = state.shown_month.unwrap_or(view.current_month);
    state.selected_day = state
        .selected_day
        .filter(|&day| date_in_month(month, day).is_some());

    panel.set_text("event-calendar-prev-label", "‹");
    panel.set_text("event-calendar-next-label", "›");
    panel.set_text("event-calendar-month", month.format("%B %Y").to_string());
    for (column, weekday) in WEEKDAYS.into_iter().enumerate() {
        panel.set_text(format!("event-calendar-weekday-{column}"), weekday);
    }
    panel.set_markup("event-calendar-days", calendar_grid(&view, month));
    panel.set_class(
        "event-calendar-days",
        "calendar-running",
        view.calendar
            .event_index_for_day(view.today)
            .is_some_and(|index| view.running_on_day(view.today, index).is_some()),
    );
    optional_text(panel, "event-calendar-status", view.status());
    panel.set_class(
        "event-calendar-status",
        "calendar-running",
        view.running.is_some(),
    );
    panel.set_text("event-calendar-schedule", view.schedule());

    // Hover previews the same details as the web tooltip. Clicking keeps them
    // available when the pointer leaves the grid or the player scrolls down.
    let day = panel
        .hovered()
        .and_then(day_from_id)
        .filter(|&day| date_in_month(month, day).is_some())
        .or(state.selected_day)
        .unwrap_or(view.today);
    draw_day_details(panel, &view, month, day);
}

fn draw_day_details(panel: &mut Panel, view: &CalendarView<'_>, month: NaiveDate, day: i64) {
    let info = date_in_month(month, day).zip(view.calendar.event_index_for_day(day));
    let Some((date, index)) = info else {
        panel.set_text(
            "event-calendar-detail-title",
            "Select a day to see its schedule in your time.",
        );
        optional_text(panel, "event-calendar-detail-description", None::<&str>);
        optional_text(panel, "event-calendar-detail-schedule", None::<&str>);
        optional_text(panel, "event-calendar-detail-active", None::<&str>);
        return;
    };
    let event = &view.calendar.events[index];
    panel.set_text(
        "event-calendar-detail-title",
        format!("{} · {}", date.format("%a %d %b"), event.title),
    );
    optional_text(
        panel,
        "event-calendar-detail-description",
        (!event.description.is_empty()).then_some(event.description.as_str()),
    );
    optional_text(
        panel,
        "event-calendar-detail-schedule",
        Some(format!(
            "Schedule (your time): {}",
            view.day_schedule(day).join(" · ")
        )),
    );
    optional_text(
        panel,
        "event-calendar-detail-active",
        view.running_on_day(day, index)
            .map(|left| format!("Running now, {} left.", clock(left))),
    );
}

fn calendar_grid(view: &CalendarView<'_>, month: NaiveDate) -> String {
    let leading = month.weekday().num_days_from_monday() as usize;
    let mut days = std::iter::repeat_n(None, leading)
        .chain(month_days(month).map(Some))
        .peekable();
    let mut markup = String::new();
    while days.peek().is_some() {
        markup.push_str("<div class=\"calendar-week\">");
        for _ in WEEKDAYS {
            let Some((date, day, index)) = days
                .next()
                .flatten()
                .and_then(|(date, day)| Some((date, day, view.calendar.event_index_for_day(day)?)))
            else {
                markup.push_str("<div class=\"calendar-blank\"/>");
                continue;
            };
            let when = match day.cmp(&view.today) {
                std::cmp::Ordering::Less => " calendar-past",
                std::cmp::Ordering::Equal => " calendar-today",
                std::cmp::Ordering::Greater => "",
            };
            let number = date.day();
            let color = EVENT_COLORS[index % EVENT_COLORS.len()];
            let _ = write!(markup, "<button id=\"{DAY_PREFIX}{day}\" class=\"progression-button calendar-day{when}\"><span class=\"calendar-number\">{number}</span><span class=\"calendar-event\" style=\"border-left-color:{color}\">");
            push_escaped_text(&mut markup, &view.calendar.events[index].title);
            markup.push_str("</span></button>");
        }
        markup.push_str("</div>");
    }
    markup
}

const ROULETTE_TILES_PER_SECOND: f32 = 12.0;

pub(super) struct RouletteRoll {
    started_at: Instant,
    replied_at: Instant,
}

impl RouletteRoll {
    pub(super) fn new(started_at: Instant, replied_at: Instant) -> Self {
        Self {
            started_at,
            replied_at,
        }
    }

    fn is_rolling(&self, now: Instant) -> bool {
        self.elapsed(now) < reel_stop_seconds(ROULETTE_REEL_COUNT - 1)
    }

    fn elapsed(&self, now: Instant) -> f32 {
        now.saturating_duration_since(self.replied_at).as_secs_f32()
    }

    fn frame(&self, reel: usize, landed_symbol: u8, now: Instant) -> ReelFrame {
        let seconds = reel_stop_seconds(reel);
        let progress = self.elapsed(now) / seconds;
        if progress >= 1.0 {
            return ReelFrame::still(landed_symbol);
        }

        // Continue from the exact position at receipt, then ease to a whole tile.
        let start = reel_position(self.started_at, self.replied_at);
        let landing = (start + ROULETTE_TILES_PER_SECOND * seconds / 2.0).ceil() as usize;
        let position = start + (landing as f32 - start) * progress * (2.0 - progress);
        ReelFrame::rolling(reel, position, Some((landing, landed_symbol)))
    }
}

fn reel_stop_seconds(reel: usize) -> f32 {
    1.6 + reel as f32 * 0.55
}

fn reel_position(start: Instant, now: Instant) -> f32 {
    now.saturating_duration_since(start).as_secs_f32() * ROULETTE_TILES_PER_SECOND
}

#[cfg_attr(test, derive(Debug, PartialEq))]
struct ReelFrame {
    symbol: u8,
    next: Option<u8>,
    fraction: f32,
}

impl ReelFrame {
    fn still(symbol: u8) -> Self {
        Self {
            symbol,
            next: None,
            fraction: 0.0,
        }
    }

    fn rolling(reel: usize, position: f32, landing: Option<(usize, u8)>) -> Self {
        let tile = position as usize;
        let count = usize::from(ROULETTE_SYMBOL_COUNT);
        // Filler cycles in a different order on alternate reels; only the
        // landing tile comes from the server and can ever represent a prize.
        let stride = if reel % 2 == 0 { 1 } else { count - 1 };
        let symbol = |slot| match landing {
            Some((end, symbol)) if slot == end => symbol,
            _ => ((reel + slot * stride) % count) as u8,
        };
        Self {
            symbol: symbol(tile),
            next: Some(symbol(tile + 1)),
            fraction: position.fract(),
        }
    }
}

fn is_revealing(roulette: &RouletteState, now: Instant) -> bool {
    roulette
        .result
        .as_ref()
        .is_some_and(|result| result.roll.is_rolling(now))
}

#[derive(Clone, Copy)]
pub(super) struct RouletteInput {
    open: bool,
    spin: bool,
    refresh: bool,
}

enum RouletteAction {
    Close,
    Request(RouletteRequest),
}

impl RouletteInput {
    pub(super) fn new(roulette: &RouletteState, open: bool, now: Instant) -> Self {
        // Snapshot the guards before incoming replies and automatic refreshes.
        // A click queued on the old view must not become valid because of them.
        let revealing = is_revealing(roulette, now);
        Self {
            open,
            spin: !revealing && roulette.can_spin(now),
            refresh: !revealing && roulette.pending.is_none(),
        }
    }

    fn action(self, clicks: &[String]) -> Option<RouletteAction> {
        if !self.open {
            return None;
        }
        if clicks.iter().any(|id| id == "roulette-close") {
            return Some(RouletteAction::Close);
        }
        clicks.iter().find_map(|id| match id.as_str() {
            "roulette-spin" if self.spin => Some(RouletteAction::Request(RouletteRequest::Spin)),
            "roulette-refresh" if self.refresh => {
                Some(RouletteAction::Request(RouletteRequest::Status))
            }
            _ => None,
        })
    }
}

fn draw_roulette(
    panel: &mut Panel,
    open: &mut bool,
    roulette: &mut RouletteState,
    connection: &GameConnection,
    now: Instant,
    blocked: bool,
    input: RouletteInput,
) {
    let Some(clicks) = begin_panel(panel, *open, blocked) else {
        return;
    };
    match input.action(&clicks) {
        Some(RouletteAction::Close) => {
            *open = false;
            panel.visible = false;
            return;
        }
        Some(RouletteAction::Request(request)) if !is_revealing(roulette, now) => {
            roulette.request(connection, now, request);
        }
        _ => {}
    }

    panel.set_text("roulette-title", "Daily Roulette");
    panel.set_text("roulette-close-label", "×");
    panel.set_text("roulette-marquee", "LUCKY SPIN");
    let waiting = roulette.pending_spin_started_at();
    let revealing = is_revealing(roulette, now);
    let spinning = waiting.is_some() || revealing;
    panel.set_text(
        "roulette-spin-label",
        if spinning { "Spinning…" } else { "Spin!" },
    );
    panel.set_text("roulette-refresh-label", "Refresh status");
    let ready = !spinning && roulette.can_spin(now);
    panel.set_class("roulette-spin", "disabled", !ready);
    panel.set_class(
        "roulette-refresh",
        "disabled",
        spinning || roulette.pending.is_some(),
    );
    panel.set_class("roulette-status", "ready", ready);
    let status = if revealing {
        Some("Reels are stopping…".into())
    } else {
        roulette.status_text(now)
    };
    optional_text(panel, "roulette-status", status);
    optional_text(panel, "roulette-notice", roulette.notice);

    let result = roulette.result.as_ref();
    let settled = result.filter(|_| !revealing);
    for index in 0..ROULETTE_REEL_COUNT {
        let frame = if let Some(result) = result {
            result.roll.frame(index, result.reels[index], now)
        } else if let Some(started_at) = waiting {
            ReelFrame::rolling(index, reel_position(started_at, now), None)
        } else {
            ReelFrame::still(index as u8)
        };
        let id = format!("roulette-strip-{index}");
        panel.set_markup(&id, reel_markup(frame.symbol, frame.next));
        panel.set_property(
            id,
            "transform",
            format!("translateY(-{:.2}%)", frame.fraction * 100.0),
        );
        panel.set_class(
            format!("roulette-reel-{index}"),
            "won",
            settled.is_some_and(|result| result.winning_reel(index)),
        );
    }
    panel.set_class(
        "roulette-result",
        "won",
        settled.is_some_and(|result| result.prize.is_some()),
    );
    panel.set_class(
        "roulette-result",
        "jackpot",
        settled.is_some_and(|result| result.jackpot()),
    );
    optional_text(
        panel,
        "roulette-result",
        settled.map(|result| result.outcome()),
    );
    optional_text(
        panel,
        "roulette-balance",
        settled.map(|result| result.balance()),
    );
    hidden(panel, "roulette-paytable", roulette.prizes.is_empty());
    panel.set_text(
        "roulette-paytable-title",
        "Paytable — identical symbols from the left",
    );
    panel.set_markup("roulette-prizes", paytable(roulette));
    optional_text(
        panel,
        "roulette-union-note",
        roulette
            .prizes
            .iter()
            .any(|&prize| roulette.prize_locked(prize))
            .then_some("Join a union to win union points."),
    );
}

fn symbol_art(symbol: u8) -> &'static str {
    const ART: [&str; ROULETTE_SYMBOL_COUNT as usize] = [
        "roulette-art-zuly",
        "roulette-art-mall",
        "roulette-art-union",
        "roulette-art-jelly",
        "roulette-art-moon",
        "roulette-art-rose",
    ];
    ART.get(usize::from(symbol)).copied().unwrap_or("")
}

fn reel_markup(symbol: u8, next: Option<u8>) -> String {
    let mut markup = String::new();
    for symbol in std::iter::once(symbol).chain(next) {
        let art = symbol_art(symbol);
        let _ = write!(
            markup,
            r#"<div class="roulette-tile"><div class="roulette-symbol {art}"/><div class="roulette-reel-name">"#
        );
        push_escaped_text(&mut markup, symbol_name(symbol));
        markup.push_str("</div></div>");
    }
    markup
}

fn paytable(roulette: &RouletteState) -> String {
    let mut markup = String::new();
    for &prize in &roulette.prizes {
        let locked = if roulette.prize_locked(prize) {
            " locked"
        } else {
            ""
        };
        let symbol = prize.kind.symbol();
        let art = symbol_art(symbol);
        let _ = write!(
            markup,
            r#"<div class="roulette-prize{locked}"><div class="roulette-prize-match"><div class="roulette-prize-icon {art}"/><span>{} × "#,
            prize.count
        );
        push_escaped_text(&mut markup, symbol_name(symbol));
        markup.push_str("</span></div><div class=\"roulette-prize-amount\">");
        push_escaped_text(&mut markup, &prize_text(prize));
        markup.push_str("</div></div>");
    }
    markup
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn month_grid_starts_on_monday_and_escapes_server_titles() {
        let calendar = serde_json::from_str(
            r#"{
            "timezone":"Europe/Paris", "utc_offset_minutes":60,
            "start_minutes":[0], "duration_minutes":1440, "anchor_date":"2026-03-01",
            "events":[{"key":"test", "title":"<XP>&{{bonus}}"}]
        }"#,
        )
        .unwrap();
        let state = super::super::CalendarState {
            calendar,
            active: None,
        };
        let utc = DateTime::parse_from_rfc3339("2026-02-28T23:30:00Z")
            .unwrap()
            .timestamp();
        let view = CalendarView::new(Some(&state), Instant::now(), utc).unwrap();
        let month = NaiveDate::from_ymd_opt(2026, 3, 1).unwrap();
        assert_eq!(view.current_month, month); // It is already March on the server.
        let markup = calendar_grid(&view, month);
        let first = format!("id=\"{DAY_PREFIX}{}\"", view.today);
        let before_first = markup.split_once(first.as_str()).unwrap().0;
        assert_eq!(before_first.matches("calendar-blank").count(), 6);
        assert_eq!(markup.matches("calendar-week").count(), 6);
        assert!(markup.contains("calendar-today"));
        assert!(markup.contains("&lt;XP&gt;&amp;&#123;&#123;bonus&#125;&#125;"));
        assert_eq!(date_in_month(month, view.today), Some(month));
        assert_eq!(date_in_month(month, view.today - 1), None);
    }

    #[test]
    fn roulette_reels_keep_moving_on_reply_then_land_left_to_right() {
        use std::time::Duration;

        let mut roulette = RouletteState::default();
        let started = Instant::now();
        let replied = started + Duration::from_millis(430);
        let (client_message_tx, _outgoing) = tokio::sync::mpsc::unbounded_channel();
        let connection = GameConnection {
            client_message_tx,
            server_message_rx: crossbeam_channel::never(),
        };
        roulette.set_status(started, true, 60);
        roulette.request(&connection, started, RouletteRequest::Spin);
        assert_eq!(roulette.pending_spin_started_at(), Some(started));
        roulette.receive(
            &rose_game_common::messages::server::ServerMessage::DailyRouletteResult {
                reels: [5, 1, 1, 4],
                prize: None,
                seconds_until_reset: 60,
                mall_points: 225,
            },
            replied,
        );
        let result = roulette.result.as_ref().unwrap();
        for (index, &symbol) in result.reels.iter().enumerate() {
            let waiting = ReelFrame::rolling(index, reel_position(started, replied), None);
            assert_eq!(result.roll.frame(index, symbol, replied), waiting);
            let stop = replied + Duration::from_secs_f32(reel_stop_seconds(index));
            assert!(result
                .roll
                .frame(index, symbol, stop - Duration::from_millis(50))
                .next
                .is_some());
            assert_eq!(
                result.roll.frame(index, symbol, stop),
                ReelFrame::still(symbol)
            );
        }
        let refresh = ["roulette-refresh".to_owned()];
        let last_stop = replied + Duration::from_millis(3250);
        assert!(is_revealing(
            &roulette,
            last_stop - Duration::from_millis(1)
        ));
        assert!(RouletteInput::new(&roulette, true, replied)
            .action(&refresh)
            .is_none());
        assert!(!is_revealing(&roulette, last_stop));
        assert!(matches!(
            RouletteInput::new(&roulette, true, last_stop).action(&refresh),
            Some(RouletteAction::Request(RouletteRequest::Status))
        ));
        assert!(result.prize.is_none());
    }

    #[test]
    fn a_late_click_does_not_spin_after_reset_or_reopening() {
        let mut roulette = RouletteState::default();
        let now = Instant::now();
        roulette.set_status(now, true, 1);
        let spin = ["roulette-spin".to_owned()];
        assert!(matches!(
            RouletteInput::new(&roulette, true, now).action(&spin),
            Some(RouletteAction::Request(RouletteRequest::Spin))
        ));
        assert!(RouletteInput::new(&roulette, false, now)
            .action(&spin)
            .is_none());
        let reset = roulette.reset_at.unwrap();
        let old_input = RouletteInput::new(&roulette, true, reset);
        roulette.set_status(reset, true, 60);
        assert!(roulette.can_spin(reset));
        assert!(old_input.action(&spin).is_none());
        assert!(matches!(
            RouletteInput::new(&roulette, true, now)
                .action(&[spin[0].clone(), "roulette-close".to_owned()]),
            Some(RouletteAction::Close)
        ));
    }
}
