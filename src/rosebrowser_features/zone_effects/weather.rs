use std::{
    collections::HashMap,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use anyhow::{ensure, Result};
use bevy::prelude::Resource;
use rose_data::ZoneId;
use rose_file_readers::{RoseFileReader, VfsPathBuf, VirtualFilesystem};
use serde::Deserialize;

use crate::asset_source::AssetDirectory;

const NATIVE_CYCLE_SECONDS: f32 = 72.0;
const STORM_INTERVAL_SECONDS: u64 = 3 * 60 * 60;
const FLASH_CUES: [u64; 3] = [13, 28, 44];
const FLASH_RISE: f32 = 0.08;
const FLASH_DURATION: f32 = 0.48;
const THUNDER_DELAY: u64 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Rain,
    Snow,
    Flowers,
    Leaves,
}

impl Kind {
    pub(super) fn effect_path(self) -> Option<&'static str> {
        Some(match self {
            Self::Rain => return None,
            Self::Snow => "3DDATA/EFFECT/_SNOW_01.EFT",
            Self::Flowers => "3DDATA/EFFECT/_FLOWER_01.EFT",
            Self::Leaves => "3DDATA/EFFECT/_ED_LEAF01.EFT",
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Mode {
    SeasonalSnow,
    Classic(Kind),
    Immersive(Kind),
}

impl Mode {
    pub(super) fn kind(self) -> Kind {
        match self {
            Self::SeasonalSnow => Kind::Snow,
            Self::Classic(kind) | Self::Immersive(kind) => kind,
        }
    }
}

#[derive(Default)]
pub(super) struct Catalog(HashMap<ZoneId, ZoneWeather>);

struct ZoneWeather {
    path: VfsPathBuf,
    native: Option<Kind>,
    sheltered: Option<bool>,
}

#[derive(Deserialize)]
struct ZoneCatalog {
    format_version: u32,
    zones: Vec<ZoneRow>,
}

#[derive(Deserialize)]
struct ZoneRow {
    id: u16,
    file: String,
    #[serde(default)]
    is_underground: bool,
    #[serde(default)]
    bg_image: u16,
    #[serde(default)]
    weather_type: u32,
}

impl Catalog {
    pub(super) fn load(assets: AssetDirectory<'_>) -> Self {
        const FILE: &str = "list_zone.json";
        match assets.read_json(FILE).and_then(Self::from_catalog) {
            Ok(catalog) => catalog,
            Err(error) => {
                log::warn!(
                    "Local weather unavailable from {}: {error:#}",
                    assets.describe(FILE)
                );
                Self::default()
            }
        }
    }

    fn from_catalog(catalog: ZoneCatalog) -> Result<Self> {
        ensure!(
            catalog.format_version == 1,
            "unsupported zone catalog version"
        );
        let mut zones = HashMap::new();
        for row in catalog.zones {
            let Some(id) = ZoneId::new(row.id) else {
                continue;
            };
            let path = VfsPathBuf::new(&row.file);
            if !path.path().extension().is_some_and(|ext| ext == "ZON") {
                continue;
            }
            // Some indoor/transit skies are not flagged underground in list_zone.
            let sheltered = row.is_underground || matches!(row.bg_image, 1 | 3 | 4 | 14 | 16);
            let native = match row.weather_type {
                1 => Some(Kind::Snow),
                2 => Some(Kind::Flowers),
                3 => Some(Kind::Leaves),
                _ => None,
            };
            ensure!(
                zones
                    .insert(
                        id,
                        ZoneWeather {
                            path,
                            native,
                            sheltered: sheltered.then_some(true)
                        }
                    )
                    .is_none(),
                "duplicate weather row for zone {}",
                row.id
            );
        }
        Ok(Self(zones))
    }

    pub(super) fn world_mode(
        &mut self,
        id: ZoneId,
        immersive: bool,
        vfs: &VirtualFilesystem,
    ) -> Option<Mode> {
        let row = self.0.get_mut(&id)?;
        if immersive
            && !*row.sheltered.get_or_insert_with(|| {
                // ZonFile skips ECONOMY. As on web, either the ZON or list_zone can
                // mark a map underground. Read just this flag, once per zone.
                vfs.open_file(&row.path)
                    .ok()
                    .and_then(|file| economy_underground(RoseFileReader::from(&file)))
                    .unwrap_or(false)
            })
        {
            Some(Mode::Immersive(row.native.unwrap_or(Kind::Rain)))
        } else {
            row.native.map(Mode::Classic)
        }
    }
}

fn economy_underground(mut reader: RoseFileReader<'_>) -> Option<bool> {
    let blocks = reader.read_u32().ok()?;
    for _ in 0..blocks {
        let kind = reader.read_u32().ok()?;
        let offset = reader.read_u32().ok()?;
        if kind == 4 {
            reader.set_position(offset.into());
            let name_length = reader.read_u8().ok()?;
            reader.skip(name_length.into());
            return Some(reader.read_u32().ok()? != 0);
        }
    }
    None
}

pub(super) fn instance_kind(id: ZoneId) -> Option<Kind> {
    // Outdoor subset of instance-map-themes.js: alpine/ice/snow takes priority
    // over the atlas, Eldeon skies get leaves, cavern vistas get nothing.
    Some(match id.get() {
        304 | 305 | 316 | 318 | 404 | 407 | 408 => Kind::Snow,
        310 | 313 | 409 => Kind::Leaves,
        301 | 308 | 312 | 315 | 317 | 401 | 402 | 406 => Kind::Rain,
        _ => return None,
    })
}

#[derive(Resource)]
pub(super) struct StormTime(pub(super) fn() -> Duration);

impl Default for StormTime {
    fn default() -> Self {
        Self(|| {
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
        })
    }
}

#[derive(Default, Debug, Clone, Copy, PartialEq)]
pub(super) struct Frame {
    pub(super) amount: f32,
    pub(super) flash: f32,
    pub(super) thunder: bool,
}

#[derive(Default)]
pub(super) struct Cycle {
    native_time: f32,
    last_rain_update: Option<Duration>,
}

impl Cycle {
    pub(super) fn sample(
        &mut self,
        mode: Mode,
        delta: f32,
        time: &StormTime,
        lightning: bool,
    ) -> Frame {
        match mode {
            Mode::Immersive(Kind::Rain) => self.rain((time.0)(), lightning),
            Mode::Immersive(_) => {
                let delta = if delta.is_finite() {
                    delta.max(0.0)
                } else {
                    0.0
                };
                self.native_time =
                    (self.native_time + delta % NATIVE_CYCLE_SECONDS) % NATIVE_CYCLE_SECONDS;
                Frame {
                    amount: precipitation(self.native_time),
                    ..Frame::default()
                }
            }
            Mode::Classic(_) | Mode::SeasonalSnow => Frame {
                amount: 1.0,
                ..Frame::default()
            },
        }
    }

    fn rain(&mut self, now: Duration, lightning: bool) -> Frame {
        // Storms are anchored to UTC, not to login, map entry or the setting toggle.
        let storm_start =
            Duration::from_secs(now.as_secs() / STORM_INTERVAL_SECONDS * STORM_INTERVAL_SECONDS);
        let time = (now - storm_start).as_secs_f32();
        let previous = self
            .last_rain_update
            .replace(now)
            .filter(|last| *last >= storm_start);
        let mut frame = Frame {
            amount: precipitation(time),
            ..Frame::default()
        };
        if frame.amount > 0.0 {
            for cue in FLASH_CUES {
                // Sound is independent of the visual accessibility toggle, like web.
                let thunder_at = storm_start + Duration::from_secs(cue + THUNDER_DELAY);
                frame.thunder |=
                    previous.is_some_and(|last| last < thunder_at && now >= thunder_at);

                let age = time - cue as f32;
                if lightning && (0.0..FLASH_DURATION).contains(&age) {
                    frame.flash = 0.6
                        * smoothstep(0.0, FLASH_RISE, age)
                        * (1.0 - smoothstep(FLASH_RISE, FLASH_DURATION, age));
                }
            }
        }
        frame
    }
}

fn smoothstep(start: f32, end: f32, value: f32) -> f32 {
    let t = ((value - start) / (end - start)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn precipitation(time: f32) -> f32 {
    smoothstep(2.0, 12.0, time) * (1.0 - smoothstep(48.0, 62.0, time))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(n: u16) -> ZoneId {
        ZoneId::new(n).unwrap()
    }

    #[test]
    fn catalog_matches_world_and_instance_weather() {
        let vfs = crate::rosebrowser_features::test_pack::vfs(&[(
            "ROSEPORTAL/CATALOGS/CLIENT/list_zone.json",
            include_bytes!("../../../../rosebrowser/content/list_zone.json"),
        )]);
        let mut catalog = Catalog::load(AssetDirectory::Packed(
            &vfs,
            crate::asset_source::CLIENT_CATALOGS_PREFIX,
        ));
        for (zone, classic, immersive) in [
            (1, None, Some(Mode::Immersive(Kind::Rain))),
            (19, None, None), // transit sky, not marked underground
            (33, None, None), // Goblin Cave B3
            (
                52,
                Some(Mode::Classic(Kind::Snow)),
                Some(Mode::Immersive(Kind::Snow)),
            ),
            (
                62,
                Some(Mode::Classic(Kind::Leaves)),
                Some(Mode::Immersive(Kind::Leaves)),
            ),
            (
                70,
                Some(Mode::Classic(Kind::Snow)),
                Some(Mode::Immersive(Kind::Snow)),
            ),
        ] {
            assert_eq!(catalog.world_mode(id(zone), false, &vfs), classic);
            assert_eq!(catalog.world_mode(id(zone), true, &vfs), immersive);
        }
        assert_eq!(catalog.world_mode(id(17), true, &vfs), None); // empty file row
        assert_eq!(instance_kind(id(304)), Some(Kind::Snow));
        assert_eq!(instance_kind(id(316)), Some(Kind::Snow)); // alpine, not a snow surface
        assert_eq!(instance_kind(id(308)), Some(Kind::Rain)); // Junon sky on Eldeon tiles
        assert_eq!(instance_kind(id(313)), Some(Kind::Leaves));
        assert_eq!(instance_kind(id(405)), None); // cavern even with Eldeon fog atlas
    }

    #[test]
    fn zon_economy_can_shelter_a_map_even_when_the_zone_row_does_not() {
        use rose_file_readers::{VfsFile, VfsPath, VirtualFilesystemDevice};
        struct Underground;
        impl VirtualFilesystemDevice for Underground {
            fn open_file(&self, _: &VfsPath) -> Result<VfsFile<'_>> {
                // One ECONOMY block at offset 12, length-prefixed name, underground flag.
                Ok(VfsFile::View(&[
                    1, 0, 0, 0, 4, 0, 0, 0, 12, 0, 0, 0, 1, b'Z', 1, 0, 0, 0,
                ]))
            }
            fn exists(&self, _: &VfsPath) -> bool {
                true
            }
        }
        let input = br#"{"format_version":1,"zones":[{"id":1,"file":"MAP.ZON"},{"id":2,"file":"MAP.ZON","weather_type":2}]}"#;
        let mut catalog = Catalog::from_catalog(serde_json::from_slice(input).unwrap()).unwrap();
        let vfs = VirtualFilesystem::new(vec![Box::new(Underground)]);
        assert_eq!(catalog.world_mode(id(1), true, &vfs), None);
        assert_eq!(
            catalog.world_mode(id(2), true, &vfs),
            Some(Mode::Classic(Kind::Flowers))
        );
        assert_eq!(economy_underground(RoseFileReader::from(&[1, 0][..])), None);
    }

    #[test]
    fn storms_follow_wall_clock_and_thunder_does_not_replay_on_join() {
        let mut clock = Cycle::default();
        let seconds = Duration::from_secs;
        assert_eq!(clock.rain(seconds(0), true), Frame::default());
        assert_eq!(clock.rain(seconds(7), false).amount, 0.5);
        let peak = Duration::from_millis(13_080);
        assert_eq!(clock.rain(peak, false).flash, 0.0);
        assert!(clock.rain(peak, true).flash > 0.59);
        assert_eq!(clock.rain(peak, false).flash, 0.0);
        assert!(clock.rain(seconds(14), false).thunder);
        assert!(!clock.rain(seconds(14), false).thunder);
        assert!(clock.rain(seconds(46), false).thunder); // coalesce two cues
        assert_eq!(clock.rain(seconds(55), false).amount, 0.5);
        assert_eq!(clock.rain(seconds(62), true), Frame::default());
        assert_eq!(clock.rain(seconds(72 + 7), true), Frame::default());
        let late = seconds(STORM_INTERVAL_SECONDS + 30);
        assert_eq!(
            clock.rain(late, true),
            Frame {
                amount: 1.0,
                ..Frame::default()
            }
        );
        assert_eq!(clock.rain(late, true), Cycle::default().rain(late, true));
    }

    #[test]
    fn immersive_efts_cycle_on_visit_time_without_lightning_or_thunder() {
        let mut clock = Cycle::default();
        let time = StormTime(|| Duration::from_millis(13_080));
        let mode = Mode::Immersive(Kind::Snow);
        assert_eq!(clock.sample(mode, f32::NAN, &time, true), Frame::default());
        assert_eq!(
            clock.sample(mode, 12.0, &time, true),
            Frame {
                amount: 1.0,
                ..Frame::default()
            }
        );
        assert_eq!(clock.sample(mode, 50.0, &time, true), Frame::default());
        assert_eq!(clock.sample(mode, 22.0, &time, true).amount, 1.0);
        assert_eq!(
            clock
                .sample(Mode::Classic(Kind::Snow), 62.0, &time, true)
                .amount,
            1.0
        );
    }
}
