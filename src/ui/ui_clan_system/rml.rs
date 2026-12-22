use std::{collections::HashMap, fmt::Write};

use crate::{
    rmlui::{edit_in_box, push_escaped_text, Panel, SlotVisual},
    ui::ui_create_clan::clan_mark_sprites,
};

use super::{
    confirm_clan_change, egui, format_amount, member_count, member_permissions, open_creation,
    rank_name, sorted_members, submit_invite, Clan, ClanChange, ClanDetails, ClanMember,
    ClanMemberPosition, ClanPrompt, Commander, Entity, EventWriter, GameConnection, GameData,
    Master, MessageBoxEvent, RankChanges, UiResources, UiStateClan, UiStateWindows,
};

const NAME_EDITOR: &str = "clan-invite-name";
const INVITE_VIEW: &str = "clan-invite-view";

#[derive(Clone, Copy)]
pub(super) struct View<'a> {
    pub(super) entity: Entity,
    pub(super) own_name: &'a str,
    pub(super) clan_id: Option<u32>,
    pub(super) details: Option<ClanDetails<'a>>,
    pub(super) requirements: (bool, bool),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Page {
    NoClan,
    Loading,
    Members,
    Skills,
    Invite,
    Successor,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Action {
    Close,
    OpenEditor,
    Tab(bool),
    Refresh,
    OpenInvite,
    SubmitInvite,
    PickSuccessor,
    SelectSuccessor(String),
    CancelPrompt,
    Change(ClanChange),
}

#[derive(Debug, PartialEq, Eq)]
struct Controls {
    identity: (Entity, Option<u32>),
    page: Page,
    rank: Option<ClanMemberPosition>,
    actions: HashMap<String, Action>,
}

impl Controls {
    fn new(
        entity: Entity,
        clan_id: Option<u32>,
        page: Page,
        rank: Option<ClanMemberPosition>,
    ) -> Self {
        let mut controls = Self {
            identity: (entity, clan_id),
            page,
            rank,
            actions: HashMap::new(),
        };
        controls.bind("clan-close", Action::Close);
        controls
    }

    fn bind(&mut self, id: impl Into<String>, action: Action) {
        self.actions.insert(id.into(), action);
    }
}

#[derive(Default)]
pub(super) struct Presentation {
    armed: Option<Controls>,
}

impl Presentation {
    fn is_armed(&self, was_visible: bool, current: &Controls) -> bool {
        was_visible && self.armed.as_ref() == Some(current)
    }

    fn activation(
        &self,
        was_visible: bool,
        blocked: bool,
        current: &Controls,
        clicks: &[String],
    ) -> Option<Action> {
        if blocked || !self.is_armed(was_visible, current) {
            return None;
        }
        // Row IDs only identify positions. Both snapshots must bind them to the same actions.
        clicks
            .iter()
            .find_map(|id| current.actions.get(id).cloned())
    }

    fn record(
        &mut self,
        was_visible: bool,
        blocked: bool,
        primary_in_flight: bool,
        current: Controls,
    ) {
        // The host queues clicks from the last layout. On a transition (including a
        // roster reorder), wait out the release from any press on the old layout.
        self.armed = (!blocked && (!primary_in_flight || self.is_armed(was_visible, &current)))
            .then_some(current);
    }
}

pub(super) fn hide(
    ctx: &egui::Context,
    panel: Option<&mut Panel>,
    presentation: &mut Presentation,
) {
    if let Some(panel) = panel {
        panel.visible = false;
        panel.take_clicks();
    }
    presentation.armed = None;
    blur_invite(ctx);
}

pub(super) fn present(
    ctx: &egui::Context,
    panel: &mut Panel,
    windows: &mut UiStateWindows,
    state: &mut UiStateClan,
    view: View<'_>,
    connection: Option<&GameConnection>,
    can_refresh: bool,
    art: &UiResources,
    data: &GameData,
    prompts: &mut EventWriter<MessageBoxEvent>,
    mut blocked: bool,
) -> bool {
    let was_visible = std::mem::replace(&mut panel.visible, true);
    let clicks = panel.take_clicks();
    let mut projection = project(view, state, connection.is_some(), can_refresh, data);
    let mut refresh = false;
    if let Some(action) =
        state
            .presentation
            .activation(was_visible, blocked, &projection.controls, &clicks)
    {
        match action {
            Action::Close => {
                windows.clan_open = false;
                hide(ctx, Some(panel), &mut state.presentation);
                return false;
            }
            Action::OpenEditor => {
                open_creation(windows);
                hide(ctx, Some(panel), &mut state.presentation);
                return false;
            }
            Action::Tab(skills) => state.show_skills = skills,
            Action::Refresh => refresh = true,
            Action::OpenInvite => state.prompt = Some(ClanPrompt::Invite(String::new())),
            Action::SubmitInvite => {
                if let (Some(ClanPrompt::Invite(name)), Some(connection)) =
                    (&state.prompt, connection)
                {
                    if submit_invite(name, view.own_name, connection, prompts) {
                        state.prompt = None;
                    } else {
                        blocked = true;
                    }
                }
            }
            Action::PickSuccessor => {
                state.prompt = Some(ClanPrompt::Successor(None));
                refresh = true;
            }
            Action::SelectSuccessor(name) => {
                state.prompt = Some(ClanPrompt::Successor(Some(name)));
            }
            Action::CancelPrompt => state.prompt = None,
            Action::Change(change) => {
                if let (Some((clan, ..)), Some(connection)) = (view.details, connection) {
                    if matches!(change, ClanChange::TransferAndLeave(_)) {
                        state.prompt = None;
                    }
                    confirm_clan_change(change, view.entity, clan, data, prompts, connection);
                    blocked = true;
                }
            }
        }
        projection = project(view, state, connection.is_some(), can_refresh, data);
    }

    let editor_enabled = !blocked
        && state
            .presentation
            .is_armed(was_visible, &projection.controls);
    if let (Page::Invite, Some(ClanPrompt::Invite(name))) =
        (projection.controls.page, &mut state.prompt)
    {
        draw_invite(ctx, panel, name, editor_enabled);
    } else {
        blur_invite(ctx);
    }
    let primary_in_flight = ctx.input(|input| {
        input.pointer.primary_down() || input.pointer.button_released(egui::PointerButton::Primary)
    });
    render(
        panel,
        view,
        &projection.controls,
        projection.rows,
        art,
        data,
    );
    state
        .presentation
        .record(was_visible, blocked, primary_in_flight, projection.controls);
    refresh
}

struct Projection {
    controls: Controls,
    rows: String,
}

fn project(
    view: View<'_>,
    state: &UiStateClan,
    connected: bool,
    can_refresh: bool,
    data: &GameData,
) -> Projection {
    let prompt = state.prompt.as_ref().filter(|_| connected);
    let rank = view.details.map(|(_, rank, _)| rank);
    let page = match (view.clan_id, rank, prompt) {
        (None, ..) => Page::NoClan,
        (_, None, _) => Page::Loading,
        (_, Some(rank), Some(ClanPrompt::Invite(_))) if rank >= Commander => Page::Invite,
        (_, Some(Master), Some(ClanPrompt::Successor(_))) => Page::Successor,
        _ if state.show_skills => Page::Skills,
        _ => Page::Members,
    };
    let mut controls = Controls::new(view.entity, view.clan_id, page, rank);
    let mut rows = String::new();
    if matches!(page, Page::Members | Page::Skills) {
        controls.bind("clan-tab-members", Action::Tab(false));
        controls.bind("clan-tab-skills", Action::Tab(true));
        if connected {
            controls.bind(
                "clan-leave",
                if rank == Some(Master) {
                    Action::PickSuccessor
                } else {
                    Action::Change(ClanChange::Leave)
                },
            );
        }
    }
    match (page, view.details) {
        (Page::NoClan, _) => controls.bind("clan-create", Action::OpenEditor),
        (Page::Members, Some((clan, rank, _))) => {
            if connected && rank >= Commander {
                controls.bind("clan-invite-open", Action::OpenInvite);
            }
            if can_refresh {
                controls.bind("clan-refresh", Action::Refresh);
            }
            for (index, member) in sorted_members(clan).into_iter().enumerate() {
                let job = data.string_database.get_job_name(member.job);
                let fallback;
                let job = if job.is_empty() {
                    fallback = member.job.to_string();
                    &fallback
                } else {
                    job
                };
                let permissions = member_permissions(
                    rank,
                    member.position,
                    member.name.eq_ignore_ascii_case(view.own_name),
                );
                write_member_row(
                    &mut rows,
                    &mut controls,
                    index,
                    member,
                    (rank_name(data, member.position), job),
                    permissions,
                    connected,
                );
            }
        }
        (Page::Skills, Some((clan, ..))) => rows = skills_markup(clan, data),
        (Page::Invite, _) => {
            controls.bind("clan-invite-cancel", Action::CancelPrompt);
            controls.bind("clan-invite-submit", Action::SubmitInvite);
        }
        (Page::Successor, Some((clan, ..))) => {
            let selected = match prompt {
                Some(ClanPrompt::Successor(selected)) => selected.as_deref(),
                _ => None,
            };
            controls.bind("clan-successor-cancel", Action::CancelPrompt);
            rows = successors_markup(&mut controls, sorted_members(clan), view.own_name, selected);
        }
        _ => {}
    }
    Projection { controls, rows }
}

fn write_member_row(
    markup: &mut String,
    controls: &mut Controls,
    index: usize,
    member: &ClanMember,
    (rank_label, job_label): (&str, &str),
    permissions: Option<RankChanges>,
    connected: bool,
) {
    let (status, class) = if member.channel_id.is_some() {
        ("Online", "clan-online")
    } else {
        ("Offline", "clan-muted")
    };
    let _ = write!(
        markup,
        r#"<div class="clan-row"><div class="clan-member-status {class}">{status}</div>"#
    );
    text_cell(markup, "name", None, &member.name);
    text_cell(markup, "rank", Some("Rank:"), rank_label);
    let level = if member.level.level > 0 {
        member.level.level.to_string()
    } else {
        "–".into()
    };
    text_cell(markup, "level", Some("Lv.:"), &level);
    text_cell(markup, "job", Some("Job:"), job_label);
    text_cell(
        markup,
        "contribution",
        Some("Contribution:"),
        &format_amount(member.contribution.0),
    );
    markup.push_str(r#"<div class="clan-member-actions clan-tools">"#);
    if let Some((promote, demote)) = permissions {
        let rank_change = |to| ClanChange::Rank {
            name: member.name.clone(),
            from: member.position,
            to,
        };
        let disabled = if connected { "" } else { " disabled" };
        for (verb, label, change) in [
            ("promote", "Promote", promote.map(rank_change)),
            ("demote", "Demote", demote.map(rank_change)),
            ("kick", "Kick", Some(ClanChange::Kick(member.name.clone()))),
        ] {
            if let Some(change) = change {
                let id = format!("clan-member-{verb}-{index}");
                let _ = write!(
                    markup,
                    r#"<button id="{id}" class="progression-button{disabled}"><span>{label}</span></button>"#
                );
                if connected {
                    controls.bind(id, Action::Change(change));
                }
            }
        }
    } else {
        markup.push_str("–");
    }
    markup.push_str("</div></div>");
}

fn text_cell(markup: &mut String, column: &str, mobile_label: Option<&str>, text: &str) {
    let _ = write!(markup, r#"<div class="clan-member-{column}">"#);
    if let Some(label) = mobile_label {
        let _ = write!(markup, r#"<span class="clan-mobile-label">{label} </span>"#);
    }
    push_escaped_text(markup, text);
    markup.push_str("</div>");
}

fn skills_markup(clan: &Clan, data: &GameData) -> String {
    if clan.skills.is_empty() {
        return r#"<div class="progression-empty">This clan has no clan skills yet.</div>"#.into();
    }
    let mut rows = String::new();
    for &id in &clan.skills {
        rows.push_str(r#"<div class="clan-skill-row">"#);
        if let Some(skill) = data
            .skills
            .get_skill(id)
            .filter(|skill| !skill.name.is_empty())
        {
            push_escaped_text(&mut rows, skill.name);
        } else {
            let _ = write!(rows, "Clan skill #{}", id.get());
        }
        rows.push_str("</div>");
    }
    rows
}

fn successors_markup<'a>(
    controls: &mut Controls,
    members: impl IntoIterator<Item = &'a ClanMember>,
    own_name: &str,
    selected: Option<&str>,
) -> String {
    let mut rows = String::new();
    let successors = members
        .into_iter()
        .filter(|member| !member.name.eq_ignore_ascii_case(own_name));
    for (index, member) in successors.enumerate() {
        let id = format!("clan-successor-{index}");
        let active = if selected == Some(member.name.as_str()) {
            controls.bind(
                "clan-transfer",
                Action::Change(ClanChange::TransferAndLeave(member.name.clone())),
            );
            " active"
        } else {
            ""
        };
        let _ = write!(
            rows,
            r#"<button id="{id}" class="progression-button clan-successor{active}"><span>"#
        );
        push_escaped_text(&mut rows, &member.name);
        if member.channel_id.is_none() {
            rows.push_str(" (Offline)");
        }
        rows.push_str("</span></button>");
        controls.bind(id, Action::SelectSuccessor(member.name.clone()));
    }
    if rows.is_empty() {
        rows.push_str(r#"<div class="progression-empty">No other members are available to take leadership.</div>"#);
    }
    rows
}

fn hidden(panel: &mut Panel, id: &str, value: bool) {
    panel.set_class(id, "progression-hidden", value);
}

fn render(
    panel: &mut Panel,
    view: View<'_>,
    controls: &Controls,
    rows: String,
    art: &UiResources,
    data: &GameData,
) {
    let page = controls.page;
    for (id, shown) in [
        ("clan-no-clan", page == Page::NoClan),
        ("clan-loading", page == Page::Loading),
        ("clan-details", matches!(page, Page::Members | Page::Skills)),
        ("clan-members", page == Page::Members),
        ("clan-skills", page == Page::Skills),
        (INVITE_VIEW, page == Page::Invite),
        ("clan-successor-view", page == Page::Successor),
    ] {
        hidden(panel, id, !shown);
    }

    if page == Page::NoClan {
        for (id, label, met) in [
            ("clan-requirement-level", "Level 30", view.requirements.0),
            (
                "clan-requirement-money",
                "1,000,000 Zulie",
                view.requirements.1,
            ),
        ] {
            let status = if met { "✓" } else { "✗" };
            panel.set_text(id, format!("{status} {label}"));
            panel.set_class(id, "met", met);
        }
    }

    if matches!(page, Page::Members | Page::Skills) {
        if let Some((clan, rank, contribution)) = view.details {
            panel.set_text("clan-name", clan.name.as_str());
            panel.set_text("clan-level", format!("Level {}", clan.level.0));
            panel.set_text(
                "clan-description",
                if clan.description.is_empty() {
                    "No clan description."
                } else {
                    &clan.description
                },
            );
            panel.set_text("clan-points", format_amount(clan.points.0));
            panel.set_text(
                "clan-treasury",
                format!("{} Zulie", format_amount(clan.money.0)),
            );
            panel.set_text("clan-rank", rank_name(data, rank));
            panel.set_text("clan-contribution", format_amount(contribution));
            let sprites = clan_mark_sprites(art, clan.mark);
            hidden(
                panel,
                "clan-emblem-fallback",
                sprites.iter().any(Option::is_some),
            );
            for (id, sprite) in ["clan-mark-back", "clan-mark-front"]
                .into_iter()
                .zip(sprites)
            {
                panel.set_slot(
                    id,
                    SlotVisual {
                        sprite,
                        ..Default::default()
                    },
                );
            }
            if page == Page::Members {
                panel.set_text("clan-member-count", member_count(clan));
                hidden(panel, "clan-member-header", clan.members.is_empty());
                hidden(panel, "clan-invite-open", rank < Commander);
            }
        }
        panel.set_class("clan-tab-members", "active", page == Page::Members);
        panel.set_class("clan-tab-skills", "active", page == Page::Skills);
    }
    for id in [
        "clan-leave",
        "clan-invite-open",
        "clan-refresh",
        "clan-transfer",
    ] {
        panel.set_class(id, "disabled", !controls.actions.contains_key(id));
    }
    match page {
        Page::Members => panel.set_markup("clan-member-rows", rows),
        Page::Skills => panel.set_markup("clan-skills", rows),
        Page::Successor => panel.set_markup("clan-successor-rows", rows),
        _ => {}
    }
}

fn blur_invite(ctx: &egui::Context) {
    ctx.memory_mut(|memory| memory.surrender_focus(egui::Id::new(NAME_EDITOR)));
}

fn draw_invite(ctx: &egui::Context, panel: &mut Panel, name: &mut String, enabled: bool) {
    let id = egui::Id::new(NAME_EDITOR);
    let hovered = panel.hovered() == Some(NAME_EDITOR);
    if !enabled || (!hovered && ctx.input(|input| input.pointer.any_pressed())) {
        blur_invite(ctx);
    }
    // Do not register an egui hit layer where RmlUi has scrolled the field out of view.
    let rect = panel.rect(NAME_EDITOR).filter(|&rect| {
        enabled
            && (hovered || ctx.memory(|memory| memory.has_focus(id)))
            && panel.scrolled_hit_rect(NAME_EDITOR, INVITE_VIEW) == Some(rect)
    });
    let focused = if let Some(rect) = rect {
        edit_in_box(
            ctx,
            id,
            rect,
            true,
            egui::TextEdit::singleline(name)
                .char_limit(20)
                .hint_text("Player name"),
        )
        .has_focus()
    } else {
        blur_invite(ctx);
        false
    };
    hidden(panel, "clan-invite-value", rect.is_some());
    panel.set_text(
        "clan-invite-value",
        if name.is_empty() {
            "Player name"
        } else {
            name.as_str()
        },
    );
    panel.set_class("clan-invite-value", "clan-muted", name.is_empty());
    panel.set_class(NAME_EDITOR, "clan-focused", focused);
}

#[cfg(test)]
mod tests {
    use super::*;
    use rose_game_common::components::{ClanPoints, Level};
    use ClanMemberPosition::{DeputyMaster, Junior, Veteran};

    fn member(name: &str, position: ClanMemberPosition) -> ClanMember {
        ClanMember {
            name: name.into(),
            position,
            contribution: ClanPoints(1_234),
            level: Level { level: 45 },
            job: 121,
            channel_id: None,
        }
    }

    fn roster(own_rank: ClanMemberPosition, names: &[&str], connected: bool) -> (Controls, String) {
        let mut controls =
            Controls::new(Entity::from_raw(1), Some(10), Page::Members, Some(own_rank));
        let mut rows = String::new();
        for (index, name) in names.iter().enumerate() {
            let member = member(name, Junior);
            let permissions =
                member_permissions(own_rank, member.position, name.eq_ignore_ascii_case("Self"));
            write_member_row(
                &mut rows,
                &mut controls,
                index,
                &member,
                ("Junior", "Dealer & Artisan"),
                permissions,
                connected,
            );
        }
        (controls, rows)
    }

    #[test]
    fn roster_replacement_cannot_retarget_an_old_member_click_or_held_press() {
        let mut state = Presentation::default();
        let clicks = ["clan-member-kick-0".into()];
        let before = || roster(Master, &["Alice", "Boris"], true).0;
        let after = || roster(Master, &["Boris", "Alice"], true).0;
        state.record(false, false, false, before());
        assert_eq!(
            state.activation(true, false, &before(), &clicks),
            Some(Action::Change(ClanChange::Kick("Alice".into())))
        );
        assert_eq!(state.activation(true, false, &after(), &clicks), None);
        state.record(true, false, true, after()); // still pressed on the replaced roster
        assert_eq!(state.activation(true, false, &after(), &clicks), None);
        state.record(true, false, true, after()); // released this frame
        assert_eq!(state.activation(true, false, &after(), &clicks), None);
        state.record(true, false, false, after());
        assert_eq!(
            state.activation(true, false, &after(), &clicks),
            Some(Action::Change(ClanChange::Kick("Boris".into())))
        );
    }

    #[test]
    fn hidden_blocked_and_replaced_panels_discard_queued_actions() {
        let mut state = Presentation::default();
        let controls =
            |player, clan, page| Controls::new(Entity::from_raw(player), clan, page, None);
        let no_clan = |player| {
            let mut view = controls(player, None, Page::NoClan);
            view.bind("clan-create", Action::OpenEditor);
            view
        };
        let clicks = ["clan-create".into(), "clan-close".into()];
        state.record(false, false, false, no_clan(1));
        assert_eq!(state.activation(false, false, &no_clan(1), &clicks), None);
        assert_eq!(state.activation(true, true, &no_clan(1), &clicks), None);
        assert_eq!(state.activation(true, false, &no_clan(2), &clicks), None);
        assert_eq!(
            state.activation(true, false, &controls(1, Some(10), Page::Loading), &clicks),
            None
        );
        state.record(true, true, false, no_clan(1));
        state.record(true, false, true, no_clan(1));
        assert_eq!(state.activation(true, false, &no_clan(1), &clicks), None);
        state.record(true, false, false, no_clan(1));
        assert_eq!(
            state.activation(true, false, &no_clan(1), &clicks),
            Some(Action::OpenEditor)
        );
    }

    #[test]
    fn member_rows_escape_labels_and_only_bind_permitted_changes() {
        let name = "A<&\"'{{Rose}}\0>";
        let (controls, rows) = roster(DeputyMaster, &[name, "SELF"], true);
        assert!(rows.contains("A&lt;&amp;&quot;&#39;&#123;&#123;Rose&#125;&#125;�&gt;"));
        assert!(rows.contains("Dealer &amp; Artisan"));
        assert!(rows.contains("1,234"));
        assert!(!rows.contains(name));
        assert_eq!(
            controls.actions.get("clan-member-promote-0"),
            Some(&Action::Change(ClanChange::Rank {
                name: name.into(),
                from: Junior,
                to: ClanMemberPosition::Senior,
            }))
        );
        assert!(!controls.actions.contains_key("clan-member-kick-1"));
        assert!(!roster(Commander, &[name], true)
            .0
            .actions
            .contains_key("clan-member-kick-0"));
        let (disconnected, rows) = roster(Master, &[name], false);
        assert!(rows.contains(r#"id="clan-member-kick-0" class="progression-button disabled""#));
        assert!(!disconnected.actions.contains_key("clan-member-kick-0"));
    }

    #[test]
    fn transfer_binding_uses_a_current_non_self_successor_by_name() {
        let owner = member("Master", Master);
        let other = member("<Successor>", Veteran);
        let controls =
            || Controls::new(Entity::from_raw(1), Some(10), Page::Successor, Some(Master));
        let mut selected = controls();
        let rows = successors_markup(&mut selected, [&owner, &other], "master", Some(&other.name));
        assert!(rows.contains("&lt;Successor&gt; (Offline)"));
        assert_eq!(
            selected.actions.get("clan-successor-0"),
            Some(&Action::SelectSuccessor(other.name.clone()))
        );
        assert_eq!(
            selected.actions.get("clan-transfer"),
            Some(&Action::Change(ClanChange::TransferAndLeave(
                other.name.clone()
            )))
        );
        let mut departed = controls();
        assert!(
            successors_markup(&mut departed, [&owner], "Master", Some(&other.name))
                .contains("No other members")
        );
        assert!(!departed.actions.contains_key("clan-transfer"));
        let mut state = Presentation::default();
        state.record(false, false, false, selected);
        assert_eq!(
            state.activation(true, false, &departed, &["clan-transfer".into()]),
            None
        );
    }
}
