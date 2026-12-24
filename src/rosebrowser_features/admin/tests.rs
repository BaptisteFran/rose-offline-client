use bevy::{ecs::system::SystemState, prelude::World};
use tokio::sync::mpsc::{self, error::TryRecvError, UnboundedReceiver};

use super::{
    command::{CharacterName, PlayerAction, QueryKind},
    replies::Players,
    *,
};

fn account(is_admin: bool) -> Account {
    Account {
        username: "Tester".into(),
        password: String::new(),
        is_admin,
        is_support: false,
    }
}

fn connection() -> (GameConnection, UnboundedReceiver<ClientMessage>) {
    let (client_message_tx, rx) = mpsc::unbounded_channel();
    let (_, server_message_rx) = crossbeam_channel::unbounded();
    (
        GameConnection {
            client_message_tx,
            server_message_rx,
        },
        rx,
    )
}

fn game(is_admin: bool) -> (World, UnboundedReceiver<ClientMessage>) {
    let mut world = World::new();
    let (conn, rx) = connection();
    world.insert_resource(conn);
    world.insert_resource(State::new(AppState::Game));
    world.insert_resource(account(is_admin));
    world.init_resource::<AdminPanel>();
    world.spawn(PlayerCharacter);
    (world, rx)
}

fn access(world: &mut World, f: impl FnOnce(&AdminAccess<'_, '_>, &mut AdminPanel)) {
    let mut state = SystemState::<(AdminAccess, ResMut<AdminPanel>)>::new(world);
    let (access, mut panel) = state.get_mut(world);
    f(&access, &mut panel);
}

fn launcher_label(world: &mut World) -> Option<&'static str> {
    SystemState::<AdminMenu>::new(world)
        .get_mut(world)
        .launcher_label()
}

fn available(world: &mut World) -> bool {
    launcher_label(world).is_some()
}

fn open(world: &mut World) {
    assert!(available(world));
    world.resource_mut::<AdminPanel>().open = true;
}

fn intent(world: &mut World, intent: Intent) {
    access(world, |access, panel| {
        panel.handle(intent, access, Instant::now())
    });
}

#[test]
fn menu_requires_authenticated_staff_in_game_with_a_live_sender() {
    let (mut world, rx) = game(false);
    assert_eq!(launcher_label(&mut world), None);
    world.resource_mut::<Account>().is_support = true;
    assert_eq!(launcher_label(&mut world), Some("Support Panel"));
    world.insert_resource(account(true));
    assert_eq!(launcher_label(&mut world), Some("Admin Panel"));
    world.insert_resource(State::new(AppState::GameCharacterSelect));
    assert!(!available(&mut world));
    world.insert_resource(State::new(AppState::Game));
    drop(rx);
    assert!(!available(&mut world));
    let (conn, _rx) = connection();
    world.insert_resource(conn);
    assert!(available(&mut world));
    world.remove_resource::<Account>();
    assert!(!available(&mut world));
    world.insert_resource(account(true));
    world.remove_resource::<GameConnection>();
    assert!(!available(&mut world));
}

#[test]
fn support_panel_sends_teleport_immediately_and_requires_confirmation_for_kick() {
    let (mut world, mut rx) = game(false);
    world.resource_mut::<Account>().is_support = true;
    open(&mut world);
    assert_eq!(world.resource::<AdminPanel>().title(), "Support Panel");
    intent(
        &mut world,
        Intent::Request(Command::Query(QueryKind::Players)),
    );
    intent(&mut world, Intent::Request(Command::SaveAll));
    let target = CharacterName::parse("RoseTester").unwrap();
    intent(
        &mut world,
        Intent::Request(Command::Player(PlayerAction::Ban(1), target.clone())),
    );
    assert!(matches!(rx.try_recv(), Err(TryRecvError::Empty)));
    assert!(world.resource::<AdminPanel>().confirmation.is_none());

    let zone = rose_data::ZoneId::new(2).unwrap();
    intent(&mut world, Intent::Request(Command::MoveMap(zone, None)));
    assert!(matches!(rx.try_recv(), Ok(ClientMessage::Chat { text }) if text == "/mm 2"));
    assert!(world.resource::<AdminPanel>().confirmation.is_none());

    let kick = || Intent::Request(Command::support_kick("D'Arcy Rose").unwrap());
    intent(&mut world, kick());
    assert_eq!(
        world.resource::<AdminPanel>().confirmation_title(),
        "Kick D'Arcy Rose?"
    );
    assert!(matches!(rx.try_recv(), Err(TryRecvError::Empty)));
    intent(&mut world, Intent::Cancel);
    intent(&mut world, Intent::Confirm);
    assert!(matches!(rx.try_recv(), Err(TryRecvError::Empty)));

    intent(&mut world, kick());
    intent(&mut world, Intent::Confirm);
    intent(&mut world, Intent::Confirm);
    assert!(
        matches!(rx.try_recv(), Ok(ClientMessage::Chat { text }) if text == r"/kick -- 'D'\''Arcy Rose'")
    );
    assert!(matches!(rx.try_recv(), Err(TryRecvError::Empty)));

    intent(&mut world, kick());
    world.resource_mut::<Account>().is_support = false;
    intent(&mut world, Intent::Confirm);
    assert!(matches!(rx.try_recv(), Err(TryRecvError::Empty)));
    assert!(!world.resource::<AdminPanel>().open);
}

#[test]
fn mutations_need_a_new_explicit_confirmation_and_send_at_most_once() {
    let (mut world, mut rx) = game(true);
    open(&mut world);
    assert!(matches!(rx.try_recv(), Err(TryRecvError::Empty)));
    intent(&mut world, Intent::Request(Command::Level(30)));
    assert!(world.resource::<AdminPanel>().confirmation.is_some());
    assert!(matches!(rx.try_recv(), Err(TryRecvError::Empty)));
    intent(&mut world, Intent::Cancel);
    intent(&mut world, Intent::Confirm);
    assert!(matches!(rx.try_recv(), Err(TryRecvError::Empty)));
    intent(&mut world, Intent::Request(Command::Level(30)));
    intent(&mut world, Intent::Confirm);
    intent(&mut world, Intent::Confirm);
    assert!(matches!(rx.try_recv(), Ok(ClientMessage::Chat { text }) if text == "/level 30"));
    assert!(matches!(rx.try_recv(), Err(TryRecvError::Empty)));
}

#[test]
fn confirmation_rechecks_rights_even_without_a_render_update() {
    let (mut world, mut rx) = game(true);
    open(&mut world);
    intent(&mut world, Intent::Request(Command::SaveAll));
    world.resource_mut::<Account>().is_admin = false;
    intent(&mut world, Intent::Confirm);
    assert!(matches!(rx.try_recv(), Err(TryRecvError::Empty)));
    let panel = world.resource::<AdminPanel>();
    assert!(!panel.open && panel.session.is_none() && panel.confirmation.is_none());
    assert!(!available(&mut world));
}

#[test]
fn replacing_the_game_connection_discards_both_pending_actions_and_results() {
    let (mut world, mut old_rx) = game(true);
    open(&mut world);
    intent(
        &mut world,
        Intent::Request(Command::Query(QueryKind::Rates)),
    );
    assert!(matches!(old_rx.try_recv(), Ok(ClientMessage::Chat { text }) if text == "/rate list"));
    intent(
        &mut world,
        Intent::Request(Command::Query(QueryKind::Players)),
    );
    assert!(matches!(old_rx.try_recv(), Err(TryRecvError::Empty)));
    intent(&mut world, Intent::Request(Command::BuffAll));
    world.resource_mut::<AdminPanel>().replies.players = Some(Players::default());

    let (new_connection, mut new_rx) = connection();
    world.insert_resource(new_connection);
    intent(&mut world, Intent::Confirm);
    assert!(matches!(new_rx.try_recv(), Err(TryRecvError::Empty)));
    // The panel keeps only a weak sender and doesn't hold the old socket open.
    assert!(matches!(old_rx.try_recv(), Err(TryRecvError::Disconnected)));
    assert!(available(&mut world));
    let panel = world.resource::<AdminPanel>();
    assert!(!panel.open && panel.confirmation.is_none());
    assert!(panel.replies.players.is_none() && panel.replies.waiting().is_none());
}

#[test]
fn changing_the_local_character_resets_the_admin_window() {
    let (mut world, mut rx) = game(true);
    open(&mut world);
    intent(&mut world, Intent::Request(Command::Invisible));
    let player = world
        .query_filtered::<Entity, With<PlayerCharacter>>()
        .single(&world);
    world.despawn(player);
    world.spawn(PlayerCharacter);
    assert!(available(&mut world));
    intent(&mut world, Intent::Confirm);
    assert!(matches!(rx.try_recv(), Err(TryRecvError::Empty)));
    assert!(!world.resource::<AdminPanel>().open);
}

#[test]
fn scheduled_panel_and_menu_stop_rendering_as_soon_as_rights_are_lost() {
    use bevy::{prelude::Window, window::PrimaryWindow};
    use bevy_egui::{EguiContext, EguiUserTextures};

    fn menu(mut menu: AdminMenu, mut contexts: EguiContexts) {
        egui::TopBottomPanel::top("test game menu").show(contexts.ctx_mut(), |ui| {
            menu.draw_button(ui);
        });
    }

    let (connection, mut rx) = connection();
    let mut app = App::new();
    app.add_state::<AppState>()
        .insert_resource(State::new(AppState::Game))
        .insert_resource(connection)
        .insert_resource(account(true))
        .init_resource::<EguiUserTextures>()
        .add_event::<ChatboxEvent>()
        .add_systems(Update, menu.before(ui_system));
    install(&mut app);
    app.world.spawn(PlayerCharacter);
    let mut window = EguiContext::default();
    let ctx = window.get_mut().clone();
    app.world.spawn((Window::default(), PrimaryWindow, window));

    let frame = |app: &mut App| ctx.run(egui::RawInput::default(), |_| app.update());
    let shows = |output: &egui::FullOutput, text: &str| {
        output.shapes.iter().any(
            |shape| matches!(&shape.1, egui::Shape::Text(actual) if actual.galley.text() == text),
        )
    };
    open(&mut app.world);
    intent(&mut app.world, Intent::Request(Command::Level(30)));
    let _ = frame(&mut app);
    let output = frame(&mut app);
    assert!(shows(&output, "Admin"));
    assert!(shows(&output, "/level 30"));

    app.world.resource_mut::<Account>().is_admin = false;
    let output = frame(&mut app);
    assert!(!shows(&output, "Admin"));
    assert!(!shows(&output, "/level 30"));
    assert!(app.world.resource::<AdminPanel>().confirmation.is_none());
    assert!(matches!(rx.try_recv(), Err(TryRecvError::Empty)));

    app.world.resource_mut::<Account>().is_support = true;
    open(&mut app.world);
    let _ = frame(&mut app);
    let output = frame(&mut app);
    assert!(shows(&output, "Support Panel"));
    assert!(shows(&output, "Teleport to map"));
    assert!(shows(&output, "Kick player"));
    assert!(!shows(&output, "Admin"));
    assert!(!shows(&output, "Rates"));
}

#[cfg(feature = "rmlui")]
#[test]
fn ready_rml_panel_replaces_the_egui_window_and_hides_on_revocation() {
    use bevy::{prelude::Window, window::PrimaryWindow};
    use bevy_egui::{EguiContext, EguiUserTextures};

    use crate::rmlui::RmlUiPort;

    let (connection, mut rx) = connection();
    let mut port = RmlUiPort::default();
    port.admin_panel.ready = true;
    let mut app = App::new();
    app.add_state::<AppState>()
        .insert_resource(State::new(AppState::Game))
        .insert_resource(connection)
        .insert_resource(account(true))
        .insert_resource(port)
        .init_resource::<EguiUserTextures>()
        .add_event::<ChatboxEvent>();
    install(&mut app);
    app.world.spawn(PlayerCharacter);
    let mut window = EguiContext::default();
    let ctx = window.get_mut().clone();
    app.world.spawn((Window::default(), PrimaryWindow, window));

    open(&mut app.world);
    intent(&mut app.world, Intent::Request(Command::Level(30)));
    for _ in 0..2 {
        let output = ctx.run(egui::RawInput::default(), |_| app.update());
        assert!(!output.shapes.iter().any(
            |shape| matches!(&shape.1, egui::Shape::Text(text) if text.galley.text() == "/level 30")
        ));
    }
    assert!(app.world.resource::<RmlUiPort>().admin_panel.visible);
    let generation = app.world.resource::<AdminPanel>().window_generation;

    app.world.resource_mut::<Account>().is_admin = false;
    let _ = ctx.run(egui::RawInput::default(), |_| app.update());
    assert!(!app.world.resource::<RmlUiPort>().admin_panel.visible);
    let panel = app.world.resource::<AdminPanel>();
    assert!(!panel.open && panel.confirmation.is_none());
    assert_ne!(panel.window_generation, generation);
    assert!(matches!(rx.try_recv(), Err(TryRecvError::Empty)));
}
