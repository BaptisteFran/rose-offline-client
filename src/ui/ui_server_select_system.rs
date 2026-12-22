use bevy::prelude::{Commands, EventWriter, Local, Res, ResMut};
use bevy_egui::{egui, EguiContexts};

use crate::{
    events::LoginEvent,
    resources::{
        Account, LoginConnection, LoginState, ServerList, ServerListGameServer,
        ServerListWorldServer,
    },
};

#[cfg(feature = "rmlui")]
use crate::rmlui::RmlUiPort;

use super::ui_login_system::{entry_button, entry_enter_pressed, entry_window};

#[derive(Default)]
pub struct UiStateServerSelect {
    selection: Selection,
    #[cfg(feature = "rmlui")]
    rml: rml::RmlServerSelect,
}

#[derive(Default)]
struct Selection {
    world_id: Option<usize>,
    channel_id: Option<usize>,
}

impl Selection {
    fn world<'a>(&self, worlds: &'a [ServerListWorldServer]) -> Option<&'a ServerListWorldServer> {
        worlds
            .iter()
            .find(|world| Some(world.id) == self.world_id)
            .or_else(|| worlds.first())
    }

    fn set_world(&mut self, world: Option<&ServerListWorldServer>) {
        let world_id = world.map(|world| world.id);
        if self.world_id != world_id {
            self.world_id = world_id;
            self.channel_id = None;
        }
    }

    fn channel<'a>(
        &self,
        world: Option<&'a ServerListWorldServer>,
    ) -> Option<&'a ServerListGameServer> {
        let channels = &world?.game_servers;
        channels
            .iter()
            .find(|channel| Some(channel.id) == self.channel_id)
            .or_else(|| channels.first())
    }

    fn pair(&self) -> Option<(usize, usize)> {
        self.world_id.zip(self.channel_id)
    }
}

#[derive(Debug, PartialEq, Eq)]
enum ServerSelectAction {
    Back,
    Connect(usize, usize),
}

fn world_name(world: &ServerListWorldServer) -> String {
    if world.name.trim().is_empty() {
        format!("Server {}", world.id)
    } else {
        world.name.clone()
    }
}

pub fn ui_server_select_system(
    mut commands: Commands,
    mut ui_state: Local<UiStateServerSelect>,
    mut egui_context: EguiContexts,
    mut login_state: ResMut<LoginState>,
    server_list: Option<Res<ServerList>>,
    mut login_events: EventWriter<LoginEvent>,
    #[cfg(feature = "rmlui")] mut rml_ui: Option<ResMut<RmlUiPort>>,
) {
    let active = matches!(*login_state, LoginState::ServerSelect);
    #[cfg(feature = "rmlui")]
    let blocked = rml_ui
        .as_deref()
        .is_some_and(RmlUiPort::native_pointer_blocked);
    #[cfg(feature = "rmlui")]
    let rml_panel = rml_ui.as_deref_mut().and_then(|port| {
        let panel = &mut port.server_select;
        if active && panel.ready {
            Some(panel)
        } else {
            panel.visible = false;
            panel.take_clicks();
            None
        }
    });
    if !active {
        *ui_state = UiStateServerSelect::default();
        return;
    }

    let worlds = server_list
        .as_ref()
        .map_or(&[][..], |list| list.world_servers.as_slice());
    let ctx = egui_context.ctx_mut();
    #[cfg(feature = "rmlui")]
    let action = if let Some(panel) = rml_panel {
        rml::draw(ctx, &mut ui_state, worlds, panel, blocked)
    } else {
        ui_state.rml = rml::RmlServerSelect::default();
        draw_server_select(ctx, &mut ui_state.selection, worlds)
    };
    #[cfg(not(feature = "rmlui"))]
    let action = draw_server_select(ctx, &mut ui_state.selection, worlds);
    match action {
        Some(ServerSelectAction::Back) => {
            *login_state = LoginState::Input;
            *ui_state = UiStateServerSelect::default();
            commands.remove_resource::<LoginConnection>();
            commands.remove_resource::<ServerList>();
            commands.remove_resource::<Account>();
        }
        Some(ServerSelectAction::Connect(server_id, channel_id)) => {
            login_events.send(LoginEvent::SelectServer {
                server_id,
                channel_id,
            });
        }
        None => {}
    }
}

fn draw_server_select(
    ctx: &egui::Context,
    selection: &mut Selection,
    worlds: &[ServerListWorldServer],
) -> Option<ServerSelectAction> {
    entry_window(ctx, "Server Select")
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            let mut world = selection.world(worlds);
            let mut join = false;
            let list_height = ctx.input(|input| (input.screen_rect().height() * 0.24).min(160.0));

            if worlds.is_empty() {
                ui.label("No servers are available. Go back and try again.");
            } else {
                egui::ScrollArea::vertical()
                    .id_source("worlds")
                    .max_height(list_height)
                    .show(ui, |ui| {
                        for entry in worlds {
                            let response = ui.selectable_label(
                                world.is_some_and(|selected| selected.id == entry.id),
                                world_name(entry),
                            );
                            if response.clicked() {
                                world = Some(entry);
                            }
                            join |= response.double_clicked() && entry.game_servers.len() == 1;
                        }
                    });
            }

            selection.set_world(world);
            let mut channel = selection.channel(world);
            if let Some(world) = world {
                if world.game_servers.is_empty() {
                    ui.separator();
                    ui.label("No channels reported for this server yet.");
                } else if world.game_servers.len() > 1 {
                    ui.separator();
                    ui.label("Channel");
                    egui::ScrollArea::vertical()
                        .id_source("channels")
                        .max_height(list_height)
                        .show(ui, |ui| {
                            for entry in &world.game_servers {
                                let response = ui.selectable_label(
                                    channel.is_some_and(|selected| selected.id == entry.id),
                                    &entry.name,
                                );
                                if response.clicked() {
                                    channel = Some(entry);
                                }
                                join |= response.double_clicked();
                            }
                        });
                }
            }
            selection.channel_id = channel.map(|channel| channel.id);

            ui.separator();
            join |= ui
                .add_enabled(channel.is_some(), entry_button("Connect"))
                .clicked();
            if ui.button("Back").clicked() {
                Some(ServerSelectAction::Back)
            } else if ui.is_enabled() && (join || entry_enter_pressed(ctx)) {
                selection
                    .pair()
                    .map(|(world, channel)| ServerSelectAction::Connect(world, channel))
            } else {
                None
            }
        })
        .and_then(|response| response.inner.flatten())
}

#[cfg(feature = "rmlui")]
mod rml {
    use std::{collections::HashMap, fmt::Write};

    use crate::rmlui::{push_escaped_text, Panel};

    use super::super::ui_login_system::entry_input_enabled;
    use super::{
        egui, entry_enter_pressed, world_name, Selection, ServerListWorldServer,
        ServerSelectAction, UiStateServerSelect,
    };

    const DOUBLE_CLICK_DELAY: f64 = 0.3;

    fn connect_id((world, channel): (usize, usize)) -> String {
        format!("server-select-connect-{world}-{channel}")
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Row {
        World(usize),
        Channel(usize, usize),
    }

    impl Row {
        fn id(self) -> String {
            match self {
                Self::World(world) => format!("server-select-world-{world}"),
                Self::Channel(world, channel) => format!("server-select-channel-{world}-{channel}"),
            }
        }

        // Select a current row and return its join target only if this type of
        // row allows a double-click to connect.
        fn select(
            self,
            selection: &mut Selection,
            worlds: &[ServerListWorldServer],
        ) -> Option<(usize, usize)> {
            match self {
                Self::World(id) => {
                    let world = worlds.iter().find(|world| world.id == id)?;
                    selection.set_world(Some(world));
                    selection.channel_id = selection.channel(Some(world)).map(|channel| channel.id);
                    if world.game_servers.len() != 1 {
                        return None;
                    }
                }
                Self::Channel(world_id, channel_id) => {
                    let world = selection.world(worlds)?;
                    if world.id != world_id
                        || world.game_servers.len() <= 1
                        || !world
                            .game_servers
                            .iter()
                            .any(|channel| channel.id == channel_id)
                    {
                        return None;
                    }
                    selection.channel_id = Some(channel_id);
                }
            }
            selection.pair()
        }
    }

    #[derive(Default)]
    pub(super) struct RmlServerSelect {
        rows: HashMap<String, Row>,
        displayed_pair: Option<(usize, usize)>,
        last_click: Option<(Row, (usize, usize), f64)>,
    }

    impl RmlServerSelect {
        fn input(
            &mut self,
            selection: &mut Selection,
            worlds: &[ServerListWorldServer],
            clicks: &[String],
            enter: bool,
            now: f64,
        ) -> Option<ServerSelectAction> {
            if clicks.iter().any(|id| id == "server-select-back") {
                return Some(ServerSelectAction::Back);
            }

            let world = selection.world(worlds);
            selection.set_world(world);
            selection.channel_id = selection.channel(world).map(|channel| channel.id);

            let mut join = None;
            for id in clicks {
                let previous_click = self.last_click.take();
                if let Some(pair) = self.displayed_pair.filter(|&pair| id == &connect_id(pair)) {
                    if selection.pair() == Some(pair) {
                        join = Some(pair);
                    }
                    continue;
                }
                // The runtime reports chrome hits too. Only accept IDs we
                // emitted as rows, and revalidate them against the live list.
                let Some(&row) = self.rows.get(id) else {
                    continue;
                };
                let Some(pair) = row.select(selection, worlds) else {
                    continue;
                };
                if previous_click.is_some_and(|(previous, target, time)| {
                    previous == row
                        && target == pair
                        && (0.0..DOUBLE_CLICK_DELAY).contains(&(now - time))
                }) {
                    join = Some(pair);
                } else {
                    self.last_click = Some((row, pair, now));
                }
            }

            // Enter, like the pair-specific Connect hit, must refer to the displayed selection.
            if enter && self.displayed_pair == selection.pair() {
                join = selection.pair();
            }
            join.filter(|&pair| selection.pair() == Some(pair))
                .map(|(world, channel)| ServerSelectAction::Connect(world, channel))
        }

        fn append_row(&mut self, markup: &mut String, row: Row, selected: bool, name: &str) {
            let id = row.id();
            if self.rows.insert(id.clone(), row).is_some() {
                // Duplicate IDs on the wire must not make ambiguous DOM targets.
                return;
            }
            let selected = if selected {
                " server-select-selected"
            } else {
                ""
            };
            let _ = write!(
                markup,
                "<div id=\"{id}\" class=\"server-select-row{selected}\"><div class=\"server-select-row-name\">"
            );
            push_escaped_text(markup, name);
            markup.push_str("</div></div>");
        }

        fn sync(
            &mut self,
            panel: &mut Panel,
            selection: &Selection,
            worlds: &[ServerListWorldServer],
        ) {
            self.rows.clear();
            self.displayed_pair = selection.pair();
            let mut world_rows = String::new();
            for world in worlds {
                self.append_row(
                    &mut world_rows,
                    Row::World(world.id),
                    selection.world_id == Some(world.id),
                    &world_name(world),
                );
            }
            if worlds.is_empty() {
                world_rows.push_str("<div class=\"server-select-message\">No servers are available. Go back and try again.</div>");
            }
            panel.set_markup("server-select-worlds", world_rows);

            let world = selection.world(worlds);
            let channel_picker = world.filter(|world| world.game_servers.len() > 1);
            let mut channel_rows = String::new();
            if let Some(world) = channel_picker {
                for channel in &world.game_servers {
                    self.append_row(
                        &mut channel_rows,
                        Row::Channel(world.id, channel.id),
                        selection.channel_id == Some(channel.id),
                        &channel.name,
                    );
                }
            }
            panel.set_markup("server-select-channel-list", channel_rows);
            panel.set_class(
                "server-select-channels",
                "server-select-hidden",
                channel_picker.is_none(),
            );
            panel.set_class(
                "server-select-no-channels",
                "server-select-hidden",
                !world.is_some_and(|world| world.game_servers.is_empty()),
            );
            // Pointer activations can outlive the rendered layout by a frame.
            // Include the pair in the hit ID so a stale click can't join a replacement.
            let connect_markup = match self.displayed_pair {
                Some(pair) => format!(
                    "<div id=\"{}\" class=\"server-select-connect-hit\">Connect</div>",
                    connect_id(pair),
                ),
                None => "Connect".into(),
            };
            panel.set_markup("server-select-connect", connect_markup);
            panel.set_class(
                "server-select-connect",
                "server-select-disabled",
                self.displayed_pair.is_none(),
            );
        }
    }

    pub(super) fn draw(
        ctx: &egui::Context,
        state: &mut UiStateServerSelect,
        worlds: &[ServerListWorldServer],
        panel: &mut Panel,
        blocked: bool,
    ) -> Option<ServerSelectAction> {
        let mut clicks = panel.take_clicks();
        let was_visible = panel.visible;
        let enabled = was_visible
            && !blocked
            && entry_input_enabled(ctx)
            && !ctx.memory(|memory| memory.any_popup_open());
        if !enabled {
            clicks.clear();
            state.rml.last_click = None;
        }
        let enter = enabled && !ctx.wants_keyboard_input() && entry_enter_pressed(ctx);
        let action = state.rml.input(
            &mut state.selection,
            worlds,
            &clicks,
            enter,
            ctx.input(|input| input.time),
        );
        panel.visible = action.is_none();
        // Replacing RmlUi rows during a press would discard the pressed element,
        // including the second press of a double-click on a newly selected row.
        if panel.visible && (!was_visible || !ctx.input(|input| input.pointer.primary_down())) {
            state.rml.sync(panel, &state.selection, worlds);
        }
        action
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use crate::resources::ServerListGameServer;

        fn world(id: usize, channels: &[usize]) -> ServerListWorldServer {
            ServerListWorldServer {
                id,
                name: format!("World {id}"),
                game_servers: channels
                    .iter()
                    .map(|&id| ServerListGameServer {
                        id,
                        name: format!("Channel {id}"),
                    })
                    .collect(),
            }
        }

        #[test]
        fn rml_server_rows_require_displayed_ids_in_the_current_world() {
            let worlds = [world(42, &[7, 99]), world(5, &[4, 99])];
            let mut view = RmlServerSelect::default();
            let mut selection = Selection::default();
            let mut panel = Panel::default();
            view.input(&mut selection, &worlds, &[], false, 0.0);
            view.sync(&mut panel, &selection, &worlds);
            assert_eq!(selection.pair(), Some((42, 7)));

            let clicks = [
                "server-select-worlds".into(), // Chrome isn't a row.
                "server-select-world-5".into(),
                "server-select-channel-42-99".into(), // Displayed, now wrong world.
                "server-select-channel-5-99".into(),  // Valid, but never displayed there yet.
            ];
            assert_eq!(
                view.input(&mut selection, &worlds, &clicks, false, 1.0),
                None
            );
            assert_eq!(selection.pair(), Some((5, 4)));

            view.sync(&mut panel, &selection, &worlds);
            let channel = ["server-select-channel-5-99".into()];
            assert_eq!(
                view.input(&mut selection, &worlds, &channel, false, 2.0),
                None
            );
            assert_eq!(
                view.input(&mut selection, &worlds, &channel, false, 2.2),
                Some(ServerSelectAction::Connect(5, 99)),
            );
        }

        #[test]
        fn rml_server_connect_does_not_use_an_unseen_default() {
            let mut view = RmlServerSelect::default();
            let mut selection = Selection::default();
            let mut panel = Panel::default();
            let mut worlds = [world(42, &[7])];
            view.input(&mut selection, &worlds, &[], false, 0.0);
            view.sync(&mut panel, &selection, &worlds);

            let row = ["server-select-world-42".into()];
            assert_eq!(view.input(&mut selection, &worlds, &row, false, 1.0), None);
            assert_eq!(
                view.input(&mut selection, &worlds, &row, false, 1.2),
                Some(ServerSelectAction::Connect(42, 7)),
            );

            worlds[0] = world(42, &[99]);
            let old_connect = [connect_id((42, 7))];
            assert_eq!(
                view.input(&mut selection, &worlds, &old_connect, true, 2.0),
                None
            );
            assert_eq!(selection.pair(), Some((42, 99)));
            view.sync(&mut panel, &selection, &worlds);
            assert_eq!(
                view.input(&mut selection, &worlds, &old_connect, false, 3.0),
                None
            );
            assert_eq!(
                view.input(&mut selection, &worlds, &[connect_id((42, 99))], false, 3.0),
                Some(ServerSelectAction::Connect(42, 99)),
            );
            assert_eq!(
                view.input(&mut selection, &worlds, &[], true, 3.0),
                Some(ServerSelectAction::Connect(42, 99)),
            );
        }

        #[test]
        fn rml_server_row_names_are_literal_and_ids_are_unique() {
            let mut view = RmlServerSelect::default();
            let mut markup = String::new();
            let row = Row::World(42);
            view.append_row(&mut markup, row, true, "<tag> & {{literal}}");
            view.append_row(&mut markup, row, false, "Duplicate");
            assert_eq!(markup.matches("id=\"server-select-world-42\"").count(), 1);
            assert!(markup.contains("&lt;tag&gt; &amp; &#123;&#123;literal&#125;&#125;"));
        }
    }
}
