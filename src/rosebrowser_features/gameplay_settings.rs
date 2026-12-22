use std::time::Duration;

use bevy::{
    prelude::{App, Events, Last, Query, Res, ResMut, Window},
    window::RequestRedraw,
    winit::{UpdateMode, WinitSettings},
};

use crate::Config;

const UNFOCUSED_POLL_INTERVAL: Duration = Duration::from_millis(200);

pub(super) fn install(app: &mut App) {
    app.add_systems(Last, apply_background_setting);
}

fn apply_background_setting(
    config: Res<Config>,
    mut winit: ResMut<WinitSettings>,
    windows: Query<&Window>,
    mut redraw: ResMut<Events<RequestRedraw>>,
) {
    if config.interface.run_in_background {
        if !matches!(winit.unfocused_mode, UpdateMode::Continuous) {
            winit.unfocused_mode = UpdateMode::Continuous;
        }
        return;
    }

    // World/game heartbeat replies are handled on the network thread. Still
    // poll Bevy regularly to drain incoming messages and advance the session.
    if !matches!(winit.unfocused_mode, UpdateMode::ReactiveLowPower { max_wait }
        if max_wait == UNFOCUSED_POLL_INTERVAL)
    {
        winit.unfocused_mode = UpdateMode::ReactiveLowPower {
            max_wait: UNFOCUSED_POLL_INTERVAL,
        };
    }
    if !windows.iter().any(|window| window.focused) {
        // egui can request another immediate frame in PostUpdate; Winit
        // otherwise honors that request even in ReactiveLowPower mode.
        redraw.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn background_setting_keeps_a_bounded_poll_and_preserves_focused_redraws() {
        let mut app = App::new();
        app.init_resource::<Config>()
            .init_resource::<WinitSettings>()
            .add_event::<RequestRedraw>();
        install(&mut app);
        let window = app
            .world
            .spawn(Window {
                focused: false,
                ..Default::default()
            })
            .id();

        let tick = |app: &mut App| {
            app.world.send_event(RequestRedraw);
            app.update();
            !app.world.resource::<Events<RequestRedraw>>().is_empty()
        };
        assert!(!tick(&mut app));
        let settings = app.world.resource::<WinitSettings>();
        assert!(
            matches!(settings.update_mode(false), UpdateMode::ReactiveLowPower { max_wait }
            if *max_wait == UNFOCUSED_POLL_INTERVAL)
        );
        assert!(matches!(settings.update_mode(true), UpdateMode::Continuous));

        app.world.get_mut::<Window>(window).unwrap().focused = true;
        assert!(tick(&mut app));

        app.world.get_mut::<Window>(window).unwrap().focused = false;
        app.world
            .resource_mut::<Config>()
            .interface
            .run_in_background = true;
        assert!(tick(&mut app));
        assert!(matches!(
            app.world.resource::<WinitSettings>().update_mode(false),
            UpdateMode::Continuous
        ));
    }
}
