use crate::{Config, GraphicsModeConfig};
use bevy::{
    prelude::{Entity, NonSend, Query, Res, ResMut, With},
    window::{PrimaryWindow, Window, WindowMode},
    winit::WinitWindows,
};

const WINDOWED_PRESETS: &[(u32, u32)] = &[
    (640, 480),
    (800, 600),
    (960, 540),
    (1024, 576),
    (1024, 768),
    (1152, 648),
    (1152, 864),
    (1280, 720),
    (1280, 800),
    (1280, 960),
    (1280, 1024),
    (1366, 768),
    (1440, 810),
    (1440, 900),
    (1536, 864),
    (1600, 900),
    (1600, 1000),
    (1600, 1200),
    (1680, 1050),
    (1920, 1080),
    (1920, 1200),
    (2048, 1152),
    (2560, 1080),
    (2560, 1440),
    (2560, 1600),
    (2880, 1800),
    (3440, 1440),
    (3840, 1600),
    (3840, 2160),
    (5120, 1440),
];

fn logical_size(width: u32, height: u32, scale: f64) -> (u32, u32) {
    // Bevy's WindowResolution::set takes logical dimensions, not framebuffer pixels.
    (
        (f64::from(width) / scale) as u32,
        (f64::from(height) / scale) as u32,
    )
}

fn windowed_resolutions(
    display: Option<(u32, u32)>,
    modes: impl IntoIterator<Item = (u32, u32)>,
) -> Vec<(u32, u32)> {
    let display = display.filter(|&(width, height)| width > 0 && height > 0);
    let mut resolutions: Vec<_> = WINDOWED_PRESETS
        .iter()
        .copied()
        .chain(modes)
        .chain(display)
        .filter(|&(width, height)| {
            width > 0
                && height > 0
                && display.is_none_or(|(max_width, max_height)| {
                    width <= max_width && height <= max_height
                })
        })
        .collect();
    resolutions.sort_unstable();
    resolutions.dedup();
    resolutions
}

pub(super) fn windowed_fallback(resolutions: &[(u32, u32)]) -> (u32, u32) {
    // Don't switch to a giant window just because a new preset was added.
    resolutions
        .iter()
        .copied()
        .rfind(|&(width, height)| width <= 1920 && height <= 1080)
        .or_else(|| resolutions.first().copied())
        .unwrap_or((1920, 1080))
}

pub fn init_window_system(
    mut config: ResMut<Config>,
    query_window: Query<Entity, With<PrimaryWindow>>,
    winit_windows: NonSend<WinitWindows>,
) {
    let monitor = query_window
        .get_single()
        .ok()
        .and_then(|entity| winit_windows.get_window(entity))
        .and_then(|window| {
            window
                .current_monitor()
                .or_else(|| window.primary_monitor())
        });

    config.graphics.resolutions = if let Some(monitor) = monitor {
        let scale = monitor.scale_factor();
        let size = monitor.size();
        windowed_resolutions(
            Some(logical_size(size.width, size.height, scale)),
            monitor.video_modes().map(|mode| {
                let size = mode.size();
                logical_size(size.width, size.height, scale)
            }),
        )
    } else {
        windowed_resolutions(None, [])
    };
}

pub fn ui_window_system(mut windows: Query<&mut Window>, config: Res<Config>) {
    let mut window = windows.single_mut();

    match config.graphics.mode {
        GraphicsModeConfig::Window { width, height } => {
            window.resolution.set(width, height);
            window.mode = WindowMode::Windowed;
        }
        GraphicsModeConfig::Fullscreen => {
            window.mode = WindowMode::BorderlessFullscreen;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offers_common_formats_without_reported_video_modes() {
        let resolutions = windowed_resolutions(None, []);
        for size in [
            (1024, 768),
            (1280, 720),
            (1440, 900),
            (3440, 1440),
            (3840, 2160),
        ] {
            assert!(resolutions.contains(&size));
        }
        assert_eq!(windowed_fallback(&resolutions), (1920, 1080));
    }

    #[test]
    fn retina_modes_use_logical_sizes_and_fit_the_display() {
        let display = logical_size(3024, 1964, 2.0);
        assert_eq!(display, (1512, 982));
        let resolutions = windowed_resolutions(
            Some(display),
            [
                logical_size(2400, 1600, 2.0),
                (1280, 720),
                display,
                (3840, 2160),
                (0, 480),
            ],
        );
        assert!(resolutions.contains(&(1200, 800)));
        assert!(resolutions.contains(&(1440, 900)));
        assert_eq!(
            resolutions
                .iter()
                .filter(|&&size| size == (1280, 720))
                .count(),
            1
        );
        assert_eq!(resolutions.last(), Some(&display));
        assert!(resolutions
            .iter()
            .all(|&(w, h)| w > 0 && h > 0 && w <= display.0 && h <= display.1));
        assert_eq!(windowed_fallback(&resolutions), display);
    }

    #[test]
    fn high_resolution_and_ultrawide_presets_are_available_on_a_large_display() {
        let resolutions = windowed_resolutions(Some((3840, 2160)), []);
        assert!(resolutions.contains(&(2560, 1440)));
        assert!(resolutions.contains(&(3440, 1440)));
        assert!(resolutions.contains(&(3840, 2160)));
        assert!(!resolutions.contains(&(5120, 1440)));
    }
}
