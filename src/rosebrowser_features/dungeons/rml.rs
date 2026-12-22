use std::fmt::Write;

use crate::{
    rmlui::{push_escaped_text, Panel, RmlUiPort},
    ui::{native_ui_blocks_rml_pointer, UiStateDragAndDrop, UiStateWindows},
};

use super::{
    boss_names, dungeon_name, dungeon_roles_of_job, egui, selected_entry, send, CharacterInfo,
    DungeonClientRequest, DungeonKind, DungeonListEntry, DungeonMessageKind, DungeonRole,
    DungeonUi, FinderRoles, GameConnection, GameData, Instant,
};

const TILE_PREFIX: &str = "dungeon-finder-select-";
const ROLES: [(DungeonRole, &str); 3] = [
    (DungeonRole::Tank, "dungeon-finder-role-tank"),
    (DungeonRole::Healer, "dungeon-finder-role-healer"),
    (DungeonRole::Dps, "dungeon-finder-role-dps"),
];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Page {
    #[default]
    Dungeons,
    Trials,
}

impl Page {
    fn of(entry: &DungeonListEntry) -> Self {
        if entry.kind == DungeonKind::Trial.to_u8() {
            Self::Trials
        } else {
            // Legacy and unrecognized kinds remain browsable, as in the egui list.
            Self::Dungeons
        }
    }

    fn entries(
        self,
        catalog: &[DungeonListEntry],
    ) -> impl Iterator<Item = &DungeonListEntry> + Clone {
        catalog.iter().filter(move |entry| Self::of(entry) == self)
    }
}

#[derive(Default)]
pub(super) struct Finder {
    page: Option<Page>,
    selections: [u16; 2],
    presented: Option<Controls>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Browse,
    InProgress(u16),
    Queued(u16),
    Ready,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Controls {
    page: Page,
    selected: Option<u16>,
    mode: Mode,
    roles: Option<FinderRoles>,
}

#[derive(Debug, PartialEq, Eq)]
enum Action {
    Close,
    Page(Page),
    Select(u16),
    Refresh,
    Leaderboard(u16),
    Start(u16, Option<u8>),
    SetRoles(u8),
    Bots,
    Unqueue,
    ConfirmLeave,
}

impl Controls {
    fn new(state: &DungeonUi, player: Option<&CharacterInfo>) -> Self {
        let catalog = state.catalog.as_deref().unwrap_or_default();
        let page = state.finder_rml.page.unwrap_or_else(|| {
            selected_entry(catalog.iter(), state.selected_id, state.current_id)
                .map_or(Page::Dungeons, Page::of)
        });
        let selected = selected_entry(page.entries(catalog), state.selected_id, state.current_id)
            .map(|entry| entry.id);
        let mode = if let Some(id) = state.in_progress_id() {
            Mode::InProgress(id)
        } else if let Some(queue) = &state.queue {
            Mode::Queued(queue.dungeon_id)
        } else if state.ready.is_some() {
            Mode::Ready
        } else {
            Mode::Browse
        };
        let roles = player
            .filter(|_| mode == Mode::Browse && selected.is_some())
            .map(|player| state.finder_roles(dungeon_roles_of_job(player.job)));
        Self {
            page,
            selected,
            mode,
            roles,
        }
    }

    fn activation(
        self,
        previous: Option<Self>,
        clicks: &[String],
        catalog: &[DungeonListEntry],
    ) -> Option<Action> {
        if previous != Some(self) {
            return None;
        }
        // Consume a single action against the view the clicks were made on.
        clicks.iter().find_map(|id| self.action(id, catalog))
    }

    fn action(self, id: &str, catalog: &[DungeonListEntry]) -> Option<Action> {
        match id {
            "dungeon-finder-close" => Some(Action::Close),
            "dungeon-finder-tab-dungeons" => Some(Action::Page(Page::Dungeons)),
            "dungeon-finder-tab-trials" => Some(Action::Page(Page::Trials)),
            "dungeon-finder-refresh" => Some(Action::Refresh),
            "dungeon-finder-leaderboard" => self.selected.map(Action::Leaderboard),
            "dungeon-finder-enter" if self.mode == Mode::Browse => {
                Some(Action::Start(self.selected?, None))
            }
            "dungeon-finder-queue" if self.mode == Mode::Browse => Some(Action::Start(
                self.selected?,
                Some(self.roles.map_or(0, |roles| roles.selected)),
            )),
            "dungeon-finder-bots" if matches!(self.mode, Mode::Queued(_)) => Some(Action::Bots),
            "dungeon-finder-unqueue" if matches!(self.mode, Mode::Queued(_)) => {
                Some(Action::Unqueue)
            }
            "dungeon-finder-leave" if matches!(self.mode, Mode::InProgress(_)) => {
                Some(Action::ConfirmLeave)
            }
            _ => {
                if let Some((role, _)) = ROLES.into_iter().find(|&(_, button)| id == button) {
                    return self.roles?.toggled(role).map(Action::SetRoles);
                }
                let selected = id.strip_prefix(TILE_PREFIX)?.parse().ok()?;
                self.page
                    .entries(catalog)
                    .any(|entry| entry.id == selected)
                    .then_some(Action::Select(selected))
            }
        }
    }
}

impl DungeonUi {
    pub(super) fn rml_actions_blocked(
        &self,
        ctx: &egui::Context,
        port: &RmlUiPort,
        dnd: Option<&UiStateDragAndDrop>,
        windows: &UiStateWindows,
    ) -> bool {
        port.native_pointer_blocked()
            || port.message_box.visible
            || windows.exit_open
            || windows.settings_open
            || self.ready.is_some()
            || self.instance.confirm_leave
            || !ctx.input(|input| input.raw.focused)
            || dnd.is_some_and(|dnd| {
                dnd.dragged_item.is_some() || native_ui_blocks_rml_pointer(ctx, windows, dnd, port)
            })
    }

    pub(super) fn draw_rml_finder(
        &mut self,
        ctx: &egui::Context,
        port: &mut RmlUiPort,
        dnd: Option<&UiStateDragAndDrop>,
        windows: &mut UiStateWindows,
        connection: &GameConnection,
        data: &GameData,
        player: Option<&CharacterInfo>,
        now: Instant,
    ) -> bool {
        let blocked = self.rml_actions_blocked(ctx, port, dnd, windows);
        let panel = &mut port.dungeon_finder;
        let clicks = panel.take_clicks();
        let previous = self.finder_rml.presented.take();
        let was_visible = panel.visible;
        panel.visible = panel.ready && windows.dungeon_open && !windows.menu_open;
        if !panel.ready {
            self.finder_rml = Finder::default();
            return false;
        }
        if !panel.visible {
            return true;
        }

        let mut controls = Controls::new(self, player);
        if was_visible && !blocked {
            let catalog = self.catalog.as_deref().unwrap_or_default();
            if let Some(action) = controls.activation(previous, &clicks, catalog) {
                match action {
                    Action::Close => {
                        panel.visible = false;
                        windows.dungeon_open = false;
                        return true;
                    }
                    Action::Page(page) if page != controls.page => self.switch_page(controls, page),
                    Action::Page(_) => {}
                    Action::Select(id) => {
                        self.finder_rml.page = Some(controls.page);
                        self.selected_id = id;
                    }
                    Action::Refresh => {
                        send(connection, DungeonClientRequest::ListRequest);
                    }
                    Action::Leaderboard(id) => {
                        self.request_ranking(connection, id);
                    }
                    Action::Start(id, queue_roles) => {
                        self.request_start(connection, id, queue_roles)
                    }
                    Action::SetRoles(roles) => self.set_finder_roles(connection, roles),
                    Action::Bots => {
                        send(connection, DungeonClientRequest::QueueStartWithBots);
                    }
                    Action::Unqueue => {
                        send(connection, DungeonClientRequest::QueueLeave);
                    }
                    Action::ConfirmLeave => self.instance.confirm_leave = true,
                }
                controls = Controls::new(self, player);
            }
        }

        // The host queues activations from the previously laid-out document. After
        // a transition, wait out any press/release that began on that older view.
        let primary_in_flight = ctx.input(|input| {
            input.pointer.primary_down()
                || input.pointer.button_released(egui::PointerButton::Primary)
        });
        if !blocked
            && !self.instance.confirm_leave
            && ((was_visible && previous == Some(controls)) || !primary_in_flight)
        {
            self.finder_rml.presented = Some(controls);
        }
        render(panel, self, controls, data, now);
        true
    }

    fn switch_page(&mut self, controls: Controls, page: Page) {
        self.finder_rml.selections[controls.page as usize] = controls.selected.unwrap_or_default();
        self.finder_rml.page = Some(page);
        let catalog = self.catalog.as_deref().unwrap_or_default();
        if let Some(entry) = selected_entry(
            page.entries(catalog),
            self.finder_rml.selections[page as usize],
            self.current_id,
        ) {
            self.selected_id = entry.id;
        }
    }
}

fn hidden(panel: &mut Panel, id: &str, value: bool) {
    panel.set_class(id, "progression-hidden", value);
}

fn render(panel: &mut Panel, state: &DungeonUi, controls: Controls, data: &GameData, now: Instant) {
    let catalog = state.catalog.as_deref().unwrap_or_default();
    for (page, tab, list) in [
        (
            Page::Dungeons,
            "dungeon-finder-tab-dungeons",
            "dungeon-finder-list-dungeons",
        ),
        (
            Page::Trials,
            "dungeon-finder-tab-trials",
            "dungeon-finder-list-trials",
        ),
    ] {
        let active = page == controls.page;
        panel.set_class(tab, "active", active);
        hidden(panel, list, !active);
        if active {
            panel.set_markup(
                list,
                list_markup(catalog, state.catalog.is_some(), controls),
            );
        }
    }
    let selected = controls
        .selected
        .and_then(|id| controls.page.entries(catalog).find(|entry| entry.id == id));
    panel.set_class("dungeon-finder-leaderboard", "disabled", selected.is_none());
    render_details(panel, selected, data);

    hidden(panel, "dungeon-finder-roles", controls.roles.is_none());
    if let Some(roles) = controls.roles {
        for (role, button) in ROLES {
            panel.set_class(button, "active", roles.selected & role.bit() != 0);
            panel.set_class(button, "disabled", roles.toggled(role).is_none());
        }
    }

    let in_progress = matches!(controls.mode, Mode::InProgress(_));
    let queued = matches!(controls.mode, Mode::Queued(_));
    let can_start = controls.mode == Mode::Browse && selected.is_some();
    hidden(
        panel,
        "dungeon-finder-actions",
        !can_start && !queued && !in_progress,
    );
    for (id, show) in [
        ("dungeon-finder-enter", can_start),
        ("dungeon-finder-queue", can_start),
        ("dungeon-finder-bots", queued),
        ("dungeon-finder-unqueue", queued),
        ("dungeon-finder-leave", in_progress),
    ] {
        hidden(panel, id, !show);
    }

    let (activity, composition) = match controls.mode {
        Mode::InProgress(id) => (format!("In progress: {}", dungeon_name(catalog, id)), None),
        Mode::Queued(_) => state.queue.as_ref().map_or_else(Default::default, |queue| {
            (queue.summary(catalog, now), queue.role_summary())
        }),
        Mode::Ready => ("Ready check in progress.".into(), None),
        Mode::Browse => (String::new(), None),
    };
    hidden(panel, "dungeon-finder-activity", activity.is_empty());
    panel.set_class("dungeon-finder-activity", "queued", queued);
    panel.set_text("dungeon-finder-mode-status", activity);
    hidden(panel, "dungeon-finder-queue-roles", composition.is_none());
    panel.set_text(
        "dungeon-finder-queue-roles",
        composition.unwrap_or_default(),
    );

    let notice = state.notice.as_ref();
    hidden(
        panel,
        "dungeon-finder-notice",
        notice.is_none_or(|(_, text)| text.is_empty()),
    );
    panel.set_class(
        "dungeon-finder-notice",
        "error",
        notice.is_some_and(|(kind, _)| *kind == DungeonMessageKind::Error),
    );
    panel.set_text(
        "dungeon-finder-notice",
        notice.map_or("", |(_, text)| text.as_str()),
    );
}

fn list_markup(catalog: &[DungeonListEntry], loaded: bool, controls: Controls) -> String {
    let mut markup = String::new();
    for entry in controls.page.entries(catalog) {
        let selected = if controls.selected == Some(entry.id) {
            " active"
        } else {
            ""
        };
        let current = controls.mode == Mode::InProgress(entry.id);
        let current_class = if current { " current" } else { "" };
        let current_label = if current { " · In progress" } else { "" };
        let _ = write!(markup, "<button id=\"{TILE_PREFIX}{}\" class=\"progression-button dungeon-finder-tile{selected}{current_class}\"><span class=\"dungeon-finder-tile-name\">", entry.id);
        push_escaped_text(&mut markup, &entry.name);
        let _ = write!(markup, "</span><span class=\"dungeon-finder-tile-meta\">Lv. {}+ · {}–{} players{current_label}</span></button>", entry.min_level, entry.min_players, entry.max_players);
    }
    if markup.is_empty() {
        let empty = match (loaded, controls.page) {
            (false, _) => "Waiting for the dungeon list…",
            (true, Page::Dungeons) => "No dungeons listed by the server.",
            (true, Page::Trials) => "No trials listed by the server.",
        };
        let _ = write!(markup, "<div class=\"progression-empty\">{empty}</div>");
    }
    markup
}

fn render_details(panel: &mut Panel, entry: Option<&DungeonListEntry>, data: &GameData) {
    hidden(panel, "dungeon-finder-details", entry.is_none());
    let Some(entry) = entry else { return };
    panel.set_text("dungeon-finder-name", &entry.name);
    panel.set_text("dungeon-finder-description", &entry.description);
    panel.set_text(
        "dungeon-finder-level",
        format!(
            "{} minimum · {} recommended",
            entry.min_level, entry.recommended_level
        ),
    );
    panel.set_text(
        "dungeon-finder-players",
        format!("{}–{}", entry.min_players, entry.max_players),
    );
    let rewards = entry.xp != 0 || entry.zuly != 0;
    hidden(panel, "dungeon-finder-rewards-line", !rewards);
    if rewards {
        panel.set_text(
            "dungeon-finder-rewards",
            format!("{} XP · {} Zuly", entry.xp, entry.zuly),
        );
    }
    let bosses = boss_names(data, entry);
    hidden(panel, "dungeon-finder-bosses-line", bosses.is_none());
    if let Some(bosses) = bosses {
        panel.set_text("dungeon-finder-bosses", bosses);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dungeon(id: u16, kind: DungeonKind, name: &str) -> DungeonListEntry {
        DungeonListEntry {
            id,
            name: name.into(),
            description: String::new(),
            min_level: 1,
            recommended_level: 2,
            min_players: 1,
            max_players: 5,
            xp: 0,
            zuly: 0,
            bosses: Vec::new(),
            kind: kind.to_u8(),
        }
    }

    #[test]
    fn tabs_follow_native_selection_then_remember_each_kind() {
        let mut state = DungeonUi {
            catalog: Some(vec![
                dungeon(1, DungeonKind::Dungeon, "Dungeon One"),
                dungeon(2, DungeonKind::Dungeon, "Dungeon Two"),
                dungeon(3, DungeonKind::Trial, "Trial Three"),
            ]),
            selected_id: 2,
            current_id: 3,
            ..Default::default()
        };
        let dungeons = Controls::new(&state, None);
        assert_eq!(
            (dungeons.page, dungeons.selected),
            (Page::Dungeons, Some(2))
        );
        state.switch_page(dungeons, Page::Trials);
        let trials = Controls::new(&state, None);
        assert_eq!((trials.page, trials.selected), (Page::Trials, Some(3)));
        state.switch_page(trials, Page::Dungeons);
        assert_eq!(Controls::new(&state, None).selected, Some(2));
        assert_eq!(state.selected_id, 2);
    }

    #[test]
    fn stale_activations_cannot_start_or_cancel_a_different_run() {
        let browse = Controls {
            page: Page::Dungeons,
            selected: Some(2),
            mode: Mode::Browse,
            roles: None,
        };
        let clicks = ["dungeon-finder-enter".to_owned()];
        assert_eq!(
            browse.activation(Some(browse), &clicks, &[]),
            Some(Action::Start(2, None))
        );
        assert_eq!(browse.activation(None, &clicks, &[]), None);
        let previous = Controls {
            selected: Some(1),
            ..browse
        };
        assert_eq!(browse.activation(Some(previous), &clicks, &[]), None);

        let queued = Controls {
            mode: Mode::Queued(2),
            ..browse
        };
        assert_eq!(queued.activation(Some(browse), &clicks, &[]), None);
        assert_eq!(queued.activation(Some(queued), &clicks, &[]), None);
        let cancel = ["dungeon-finder-unqueue".to_owned()];
        assert_eq!(
            queued.activation(Some(queued), &cancel, &[]),
            Some(Action::Unqueue)
        );
        assert_eq!(
            queued.activation(
                Some(Controls {
                    mode: Mode::Queued(1),
                    ..queued
                }),
                &cancel,
                &[]
            ),
            None
        );
    }

    #[test]
    fn role_clicks_respect_the_job_and_keep_at_least_one_role() {
        let tank = DungeonRole::Tank.bit();
        let dps = DungeonRole::Dps.bit();
        let controls = Controls {
            page: Page::Dungeons,
            selected: Some(1),
            mode: Mode::Browse,
            roles: Some(FinderRoles {
                allowed: tank | dps,
                selected: tank,
            }),
        };
        assert_eq!(controls.action("dungeon-finder-role-tank", &[]), None);
        assert_eq!(controls.action("dungeon-finder-role-healer", &[]), None);
        assert_eq!(
            controls.action("dungeon-finder-role-dps", &[]),
            Some(Action::SetRoles(tank | dps))
        );
        assert_eq!(
            controls.action("dungeon-finder-queue", &[]),
            Some(Action::Start(1, Some(tank)))
        );
    }

    #[test]
    fn tiles_escape_names_and_only_accept_ids_in_the_visible_catalog() {
        let state = DungeonUi {
            catalog: Some(vec![
                dungeon(1, DungeonKind::Dungeon, "<Castle> & {{unsafe}}"),
                dungeon(3, DungeonKind::Trial, "Trial Three"),
            ]),
            ..Default::default()
        };
        let catalog = state.catalog.as_deref().unwrap();
        let controls = Controls::new(&state, None);
        let markup = list_markup(catalog, true, controls);
        assert!(markup.contains("<button id=\"dungeon-finder-select-1\""));
        assert!(markup.contains("&lt;Castle&gt; &amp; &#123;&#123;unsafe&#125;&#125;"));
        assert_eq!(
            controls.action("dungeon-finder-select-1", catalog),
            Some(Action::Select(1))
        );
        assert_eq!(controls.action("dungeon-finder-select-3", catalog), None);
    }
}
