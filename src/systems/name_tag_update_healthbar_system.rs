use bevy::prelude::{Parent, Query};

use rose_game_common::components::{AbilityValues, EffectivePlayerStats, HealthPoints};

use crate::{components::NameTagHealthbarForeground, render::WorldUiRect};

fn update_fill(rect: &mut WorldUiRect, bar: &NameTagHealthbarForeground, hp: i32, max_hp: i32) {
    let fraction = if max_hp > 0 {
        (hp as f32 / max_hp as f32).clamp(0.0, 1.0)
    } else {
        0.0
    };
    rect.screen_size.x = bar.full_width * fraction;
    rect.uv_max.x = bar.uv_min_x + (bar.uv_max_x - bar.uv_min_x) * fraction;
}

pub fn name_tag_update_healthbar_system(
    mut query_nametag_healthbar: Query<(&Parent, &NameTagHealthbarForeground, &mut WorldUiRect)>,
    query_parent: Query<&Parent>,
    query_health: Query<(&HealthPoints, &AbilityValues, Option<&EffectivePlayerStats>)>,
) {
    for (parent, name_tag_healthbar_fg, mut rect) in query_nametag_healthbar.iter_mut() {
        if let Ok((health_points, ability_values, effective_stats)) = query_parent
            .get(parent.get())
            .and_then(|parent| query_health.get(parent.get()))
        {
            update_fill(
                &mut rect,
                name_tag_healthbar_fg,
                health_points.hp,
                effective_stats
                    .map_or_else(|| ability_values.get_max_health(), |stats| stats.max_health),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use bevy::prelude::{Color, Vec2};

    use super::*;

    #[test]
    fn fill_remains_left_anchored_and_clamped_to_the_track() {
        let bar = NameTagHealthbarForeground {
            full_width: 88.0,
            uv_min_x: 0.25,
            uv_max_x: 0.75,
        };
        let offset = Vec2::new(-44.0, 18.0);
        let mut rect = WorldUiRect {
            image: Default::default(),
            screen_offset: offset,
            screen_size: Vec2::new(88.0, 8.0),
            uv_min: Vec2::new(bar.uv_min_x, 0.0),
            uv_max: Vec2::new(bar.uv_max_x, 1.0),
            color: Color::WHITE,
            order: 0,
        };
        for (hp, max_hp, width, uv) in [
            (100, 100, 88.0, 0.75),
            (50, 100, 44.0, 0.5),
            (0, 100, 0.0, 0.25),
            (-1, 100, 0.0, 0.25),
            (110, 100, 88.0, 0.75),
            (10, 0, 0.0, 0.25),
        ] {
            update_fill(&mut rect, &bar, hp, max_hp);
            assert_eq!(rect.screen_size, Vec2::new(width, 8.0));
            assert_eq!(rect.uv_max.x, uv);
            assert_eq!(rect.screen_offset, offset);
        }
    }
}
