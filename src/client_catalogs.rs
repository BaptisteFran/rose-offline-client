//! Native client adapters for the web catalogs in `rosebrowser/content`.
//! Asset paths are relative to the VFS (the web client's `/data/` root).

use std::{
    collections::{BTreeMap, HashSet},
    num::NonZeroUsize,
    sync::{Arc, OnceLock},
    time::Duration,
};

use anyhow::{ensure, Context, Result};
use bevy::math::{Vec2, Vec4};
use enum_map::{enum_map, EnumMap};
use rose_data::{
    ClientStrings, DungeonCorridor, DungeonLayout, DungeonRoom, EffectBulletMoveType, EffectData,
    EffectDatabase, EffectFileId, EffectId, SkyboxData, SkyboxDatabase, SkyboxId, SkyboxState,
    SoundId, StringDatabase, ZoneId, ZoneList, ZoneListEntry, WORLD_TICKS_PER_DAY,
};
use rose_file_readers::{StbFile, VfsPathBuf, VirtualFilesystem};
use serde::{de::DeserializeOwned, Deserialize};

use crate::{
    asset_source::AssetDirectory,
    zone_loader::dungeon_maps::{DungeonTheme, PackagedDungeonMap, ORIGIN_CM},
};

#[derive(Deserialize)]
struct Catalog<T> {
    format_version: u32,
    #[serde(flatten)]
    data: T,
}

fn read_catalog<T: DeserializeOwned>(dir: AssetDirectory<'_>, filename: &str) -> Result<T> {
    let catalog: Catalog<T> = dir.read_json(filename)?;
    ensure!(
        catalog.format_version == 1,
        "unsupported format_version {} in {}",
        catalog.format_version,
        dir.describe(filename)
    );
    Ok(catalog.data)
}

// The web exports can omit rows; the native databases look up by index, not by position in JSON.
fn indexed_rows<R, T>(
    mut rows: Vec<R>,
    id: impl Fn(&R) -> u16,
    mut convert: impl FnMut(R) -> Option<T>,
) -> Result<Vec<Option<T>>> {
    rows.sort_unstable_by_key(&id);
    let mut indexed = Vec::new();
    for row in rows {
        let index = usize::from(id(&row));
        ensure!(index >= indexed.len(), "duplicate catalog row ID {index}");
        indexed.resize_with(index, || None);
        indexed.push(convert(row));
    }
    Ok(indexed)
}

fn optional_path(path: &str) -> Option<VfsPathBuf> {
    (!path.trim().is_empty()).then(|| VfsPathBuf::new(path))
}

// ZoneListEntry and ClientStrings expose copyable 'static references. Own just the
// selected startup strings for the process lifetime, rather than extending a borrow
// into a StringDatabase that can be dropped.
fn startup_text(text: &str) -> &'static str {
    if text.is_empty() {
        ""
    } else {
        Box::leak(text.to_owned().into_boxed_str())
    }
}

#[derive(Deserialize)]
struct ZoneCatalog {
    zones: Vec<ZoneRow>,
}

#[derive(Deserialize)]
struct ZoneRow {
    id: u16,
    file: String,
    string_id: String,
    minimap_name: String,
    minimap_start_x: u32,
    minimap_start_y: u32,
    cnst_table: String,
    object_table: String,
    day_cycle: u32,
    morning_time: u32,
    day_time: u32,
    evening_time: u32,
    night_time: u32,
    #[serde(default)]
    pvp_state: i32,
    bg_image: u16,
    bg_music_day: String,
    bg_music_night: String,
    footstep_type: u32,
}

#[derive(Deserialize)]
struct InstanceMapRow {
    id: u16,
    name: String,
    entrance: [f32; 2],
    rooms: Vec<[f32; 3]>,
    corridors: Vec<Vec<CorridorPart>>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum CorridorPart {
    HalfWidth(f32),
    Point([f32; 2]),
}

fn parse_packaged_dungeon_maps(bytes: &[u8]) -> Result<BTreeMap<u16, PackagedDungeonMap>> {
    // Same generated client export as InstanceMaps.Stage. Never read base_zone,
    // private instance IDs or a server-side dungeon catalog at runtime.
    let rows: BTreeMap<u16, InstanceMapRow> =
        serde_json::from_slice(bytes).context("invalid packaged instance-map-layouts.json")?;
    let world = |coord: f32| ORIGIN_CM + coord * 100.0;
    rows.into_iter()
        .map(|(id, row)| {
            let zone_id = ZoneId::new(id).context("zero packaged map ID")?;
            let theme = DungeonTheme::for_zone(id)
                .with_context(|| format!("no native theme for map {id}"))?;
            let layout = DungeonLayout {
                rooms: row
                    .rooms
                    .into_iter()
                    .map(|[x, y, radius]| DungeonRoom {
                        x: world(x),
                        y: world(y),
                        radius: radius * 100.0,
                    })
                    .collect(),
                corridors: row
                    .corridors
                    .into_iter()
                    .map(|parts| {
                        let mut parts = parts.into_iter();
                        let Some(CorridorPart::HalfWidth(half_width)) = parts.next() else {
                            anyhow::bail!("missing corridor width in map {id}");
                        };
                        let points = parts
                            .map(|part| match part {
                                CorridorPart::Point([x, y]) => Ok([world(x), world(y)]),
                                _ => anyhow::bail!("invalid corridor point in map {id}"),
                            })
                            .collect::<Result<Vec<_>>>()?;
                        ensure!(points.len() >= 2, "incomplete corridor in map {id}");
                        Ok(DungeonCorridor {
                            half_width: half_width * 100.0,
                            points,
                        })
                    })
                    .collect::<Result<_>>()?,
            };
            ensure!(
                row.id != 0 && layout.contains(Vec2::from(row.entrance.map(world))),
                "invalid dungeon ID or entrance in packaged map {id}"
            );
            Ok((
                id,
                PackagedDungeonMap {
                    zone_id,
                    dungeon_id: row.id,
                    name: row.name,
                    layout,
                    theme,
                },
            ))
        })
        .collect()
}

#[cfg(feature = "packed-assets")]
static PACK_DUNGEON_MAPS: OnceLock<BTreeMap<u16, PackagedDungeonMap>> = OnceLock::new();

#[cfg(feature = "packed-assets")]
pub(crate) fn init_packed_dungeon_maps(vfs: &VirtualFilesystem) -> Result<()> {
    let bytes = crate::asset_source::read_native_asset(vfs, "instance-map-layouts.json")?;
    let maps = parse_packaged_dungeon_maps(&bytes)?;
    // Each client process runs against one mounted pack; updates start a new process.
    let _ = PACK_DUNGEON_MAPS.set(maps);
    Ok(())
}

pub(crate) fn packaged_dungeon_maps() -> Result<&'static BTreeMap<u16, PackagedDungeonMap>> {
    #[cfg(feature = "packed-assets")]
    if let Some(maps) = PACK_DUNGEON_MAPS.get() {
        return Ok(maps);
    }
    #[cfg(all(feature = "packed-assets", not(test)))]
    anyhow::bail!("Packed instance map layouts were not initialized");

    #[cfg(any(not(feature = "packed-assets"), test))]
    {
        static MAPS: OnceLock<Result<BTreeMap<u16, PackagedDungeonMap>>> = OnceLock::new();
        MAPS.get_or_init(|| {
            parse_packaged_dungeon_maps(include_bytes!(
                "../../rosebrowser/client/js/maps/instance-map-layouts.json"
            ))
        })
        .as_ref()
        .map_err(|error| anyhow::anyhow!("{error:#}"))
    }
}

/// Loads `list_zone.json` plus the presentation metadata of the packaged maps.
/// Generated maps have no ZON path; world names still use the StringDatabase.
pub fn get_zone_list(
    content_dir: AssetDirectory<'_>,
    string_database: Arc<StringDatabase>,
) -> Result<(ZoneList, HashSet<ZoneId>)> {
    let catalog: ZoneCatalog = read_catalog(content_dir, "list_zone.json")?;
    let mut pvp_zones = HashSet::new();
    let mut zones = indexed_rows(
        catalog.zones,
        |row| row.id,
        |row| {
            let id = ZoneId::new(row.id)?;
            let zon_file_path = VfsPathBuf::new(&row.file);
            // Skip empty/placeholder rows, including non-ZON labels in the file column.
            if zon_file_path.path().extension()? != "ZON" {
                return None;
            }
            if row.pvp_state != 0 {
                pvp_zones.insert(id);
            }
            let (name, description) = string_database
                .get_zone(&row.string_id)
                .map_or(("", ""), |text| (text.name, text.description));
            Some(ZoneListEntry {
                id,
                name: startup_text(name),
                description: startup_text(description),
                zon_file_path,
                minimap_path: optional_path(&row.minimap_name),
                minimap_start_x: row.minimap_start_x,
                minimap_start_y: row.minimap_start_y,
                zsc_cnst_path: VfsPathBuf::new(&row.cnst_table),
                zsc_deco_path: VfsPathBuf::new(&row.object_table),
                day_cycle: if row.day_cycle == 0 {
                    WORLD_TICKS_PER_DAY as u32
                } else {
                    row.day_cycle
                },
                morning_time: row.morning_time,
                day_time: row.day_time,
                evening_time: row.evening_time,
                night_time: row.night_time,
                skybox_id: Some(SkyboxId::new(row.bg_image)), // Sky 0 is valid.
                background_music_day: optional_path(&row.bg_music_day),
                background_music_night: optional_path(&row.bg_music_night),
                footstep_type: Some(row.footstep_type),
            })
        },
    )
    .context("invalid zone IDs in list_zone.json")?;
    for (&id, map) in packaged_dungeon_maps()? {
        pvp_zones.remove(&map.zone_id);
        let index = usize::from(id);
        if zones.len() <= index {
            zones.resize_with(index + 1, || None);
        }
        // A genuine export listed under this exact ID takes precedence.
        zones[index].get_or_insert_with(|| {
            let day_cycle = WORLD_TICKS_PER_DAY as u32;
            let music = VfsPathBuf::new(&format!("SOUND/BGM/{}.OGG", map.theme.music));
            ZoneListEntry {
                id: map.zone_id,
                name: map.name.as_str(),
                description: "",
                minimap_path: None,
                minimap_start_x: 0,
                minimap_start_y: 0,
                zon_file_path: VfsPathBuf::default(),
                zsc_cnst_path: VfsPathBuf::default(),
                zsc_deco_path: VfsPathBuf::default(),
                day_cycle,
                morning_time: 0,
                day_time: 0,
                evening_time: day_cycle,
                night_time: day_cycle,
                skybox_id: None,
                background_music_day: Some(music.clone()),
                background_music_night: Some(music),
                footstep_type: Some(map.theme.footstep),
            }
        });
    }
    Ok((ZoneList::new(string_database, zones), pvp_zones))
}

#[derive(Deserialize)]
struct EffectCatalog {
    effects: Vec<EffectRow>,
    files: Vec<EffectFileRow>,
}

#[derive(Deserialize)]
struct EffectRow {
    id: u16,
    point_effects: [String; 4],
    hit_normal: u16,
    hit_critical: u16,
    bullet: u16,
    bullet_move_type: u32,
    bullet_speed: f32,
    fire_sound: u16,
    hit_sound: u16,
}

#[derive(Deserialize)]
struct EffectFileRow {
    id: u16,
    path: String,
}

fn stb_number<T: std::str::FromStr>(stb: &StbFile, row: usize, column: usize) -> Option<T> {
    stb.try_get(row, column)?.parse().ok()
}

/// Loads effects and EFT paths from `list_effect.json`. `LIST_EFFECT.STB` only
/// supplies trail colour and duration (columns 6 and 8), absent from the export.
/// Effects without a matching STB row have no trail.
pub fn get_effect_database(
    content_dir: AssetDirectory<'_>,
    vfs: &VirtualFilesystem,
) -> Result<Arc<EffectDatabase>> {
    let catalog: EffectCatalog = read_catalog(content_dir, "list_effect.json")?;
    let stb: StbFile = vfs.read_file("3DDATA/STB/LIST_EFFECT.STB")?;
    let files = indexed_rows(
        catalog.files,
        |row| row.id,
        |row| {
            EffectFileId::new(row.id)?;
            let path = VfsPathBuf::new(&row.path);
            // As on the web, section labels in FILE_EFFECT are not assets.
            (path.path().extension()? == "EFT").then_some(path)
        },
    )
    .context("invalid effect file IDs in list_effect.json")?;
    let effects = indexed_rows(
        catalog.effects,
        |row| row.id,
        |row| {
            let index = usize::from(row.id);
            Some(EffectData {
                id: EffectId::new(row.id)?,
                point_effects: row
                    .point_effects
                    .iter()
                    .filter_map(|cell| cell.parse().ok())
                    .collect(),
                trail_colour_index: stb_number::<NonZeroUsize>(&stb, index, 6),
                trail_duration: Duration::from_millis(u64::from(
                    stb_number::<u32>(&stb, index, 8).unwrap_or_default(),
                )),
                hit_effect_normal: EffectFileId::new(row.hit_normal),
                hit_effect_critical: EffectFileId::new(row.hit_critical),
                bullet_effect: EffectFileId::new(row.bullet),
                bullet_move_type: match row.bullet_move_type {
                    1 => Some(EffectBulletMoveType::Linear),
                    2 => Some(EffectBulletMoveType::Parabola),
                    3 => Some(EffectBulletMoveType::Immediate),
                    _ => None,
                },
                bullet_speed: row.bullet_speed,
                fire_sound_id: SoundId::new(row.fire_sound),
                hit_sound_id: SoundId::new(row.hit_sound),
            })
        },
    )
    .context("invalid effect IDs in list_effect.json")?;
    Ok(Arc::new(EffectDatabase::new(effects, files)))
}

#[derive(Deserialize)]
struct SkyCatalog {
    skies: Vec<SkyRow>,
}

#[derive(Deserialize)]
struct SkyRow {
    id: u16,
    mesh: String,
    texture_day: String,
    texture_night: String,
}

fn sky_colors(
    stb: &StbFile,
    row: usize,
    column: usize,
    stride: usize,
) -> EnumMap<SkyboxState, Vec4> {
    let at = |phase| {
        // iROSE packs decimal RGB as RRR_GGG_BBB, not as bytes.
        let rgb: u32 = stb_number(stb, row, column + phase * stride).unwrap_or_default();
        let r = rgb / 1_000_000;
        let g = rgb / 1_000 % 1_000;
        let b = rgb % 1_000;
        Vec4::new(r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, 1.0)
    };
    enum_map! {
        SkyboxState::Morning => at(0),
        SkyboxState::Day => at(1),
        SkyboxState::Evening => at(2),
        SkyboxState::Night => at(3),
    }
}

/// Loads meshes and textures from `list_sky.json`. `LIST_SKY.STB` supplies only
/// the blend mode and lighting colours (columns 5–17). Web-only skies use the
/// stock lighting profile (row 0) when their own row is absent from the VFS STB.
pub fn get_skybox_database(
    content_dir: AssetDirectory<'_>,
    vfs: &VirtualFilesystem,
) -> Result<Arc<SkyboxDatabase>> {
    let catalog: SkyCatalog = read_catalog(content_dir, "list_sky.json")?;
    let stb: StbFile = vfs.read_file("3DDATA/STB/LIST_SKY.STB")?;
    let skies = indexed_rows(
        catalog.skies,
        |row| row.id,
        |row| {
            let mesh = optional_path(&row.mesh)?;
            let index = usize::from(row.id);
            let lighting = if index < stb.rows() { index } else { 0 };
            Some(SkyboxData {
                id: SkyboxId::new(row.id),
                mesh,
                texture_day: VfsPathBuf::new(&row.texture_day),
                texture_night: VfsPathBuf::new(&row.texture_night),
                lightmap_blend_op: stb_number(&stb, lighting, 5).unwrap_or_default(),
                map_ambient_color: sky_colors(&stb, lighting, 6, 1),
                character_ambient_color: sky_colors(&stb, lighting, 10, 2),
                character_diffuse_color: sky_colors(&stb, lighting, 11, 2),
            })
        },
    )
    .context("invalid sky IDs in list_sky.json")?;
    Ok(Arc::new(SkyboxDatabase::new(skies)))
}

/// Selects client UI strings by the original iROSE keys (rose-offline `4a648ba`).
pub fn get_client_strings(string_database: Arc<StringDatabase>) -> Result<Arc<ClientStrings>> {
    let get = |key| {
        startup_text(
            string_database
                .client_strings
                .get_text_string(string_database.language, key)
                .unwrap_or_default(),
        )
    };
    Ok(Arc::new(ClientStrings {
        invalid_name: get("348"),
        duration_seconds: get("315"),
        timeout: get("14"),

        equip_require_job: get("170"),
        item_class: get("106"),
        item_durability: get("434"),
        item_life: get("433"),
        item_quality: get("125"),
        item_attack_range: get("110"),
        item_attack_speed_fast: get("436"),
        item_attack_speed_normal: get("435"),
        item_attack_speed_slow: get("437"),
        item_move_speed: get("171"),
        item_weight: get("107"),
        item_requires_appraisal: get("430"),

        skill_level: get("313"),
        skill_damage_type_continuous: get("80"),
        skill_damage_type_weapon: get("81"),
        skill_damage_type_magic: get("82"),
        skill_damage_type_natural_magic: get("83"),
        skill_cast_range: get("309"),
        skill_aoe_range: get("310"),
        skill_cost_ability: get("319"),
        skill_learn_point_cost: get("506"),
        skill_require_ability: get("323"),
        skill_summon_point_cost: get("34"),
        skill_steal_ability: get("514"),
        skill_require_equipment: get("320"),
        skill_require_job: get("321"),
        skill_require_skill: get("322"),
        skill_status_effects: get("516"),
        skill_success_rate: get("318"),
        skill_duration: get("314"),
        skill_recover_xp: get("272"),
        skill_passive_ability: get("515"),
        skill_next_level_info: get("316"),
        skill_power: get("317"),
        skill_target: get("307"),
        skill_type: get("106"),

        bank_tab: get("344"),
        bank_tab_premium: get("590"),

        clan_name: get("44"),
        clan_level: get("45"),
        clan_point: get("46"),
        clan_slogan: get("47"),
        clan_money: get("48"),
        clan_ally: get("49"),
        clan_member_contribution: get("51"),
        clan_member_count: get("53"),
        clan_promote_error: get("54"),
        clan_created: get("55"),
        clan_joined: get("56"),
        clan_destroy_success: get("57"),
        clan_create_error: get("58"),
        clan_create_error_name: get("59"),
        clan_create_error_permission: get("60"),
        clan_destroyed: get("61"),
        clan_destroy_error: get("62"),
        clan_destroy_error_permission: get("63"),
        clan_join_member_accepted: get("64"),
        clan_join_error: get("65"),
        clan_join_error_permission: get("66"),
        clan_join_error_already_in_clan: get("67"),
        clan_kick_success: get("68"),
        clan_kicked: get("69"),
        clan_quit: get("70"),
        clan_invited: get("71"),
        clan_invite_rejected: get("72"),
        clan_create_error_condition: get("77"),
        clan_create_conditions: get("98"),
        clan_create_error_slogan: get("78"),
        clan_error_permission: get("76"),

        _quest_delete_confirm: get("501"),
        _string_database: string_database,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rose_data_json::full_catalog_to_string_database;
    use rose_file_readers::{
        HimFile, HostFilesystemDevice, IfoFile, TilFile, ZmsFile, ZonFile, ZscFile,
    };
    use std::path::{Path, PathBuf};

    fn workspace() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("..")
    }

    fn local_strings() -> Result<Arc<StringDatabase>> {
        let path = workspace().join("rose-offline/rose-data-json/content");
        let catalog = AssetDirectory::Loose(&path).read_json("string_tables.json")?;
        Ok(Arc::new(full_catalog_to_string_database(catalog)))
    }

    #[test]
    fn sparse_catalog_ids_preserve_holes_and_reject_duplicates() -> Result<()> {
        let rows = indexed_rows(vec![4, 0, 2], |id| *id, |id| (id != 0).then_some(id))?;
        assert_eq!(rows, vec![None, None, Some(2), None, Some(4)]);
        assert!(indexed_rows(vec![0, 0], |id| *id, |_| None::<u16>).is_err());
        Ok(())
    }

    #[test]
    fn client_strings_use_legacy_keys() -> Result<()> {
        let database = local_strings()?;
        let strings = get_client_strings(database.clone())?;
        let lookup = |key| {
            database
                .client_strings
                .get_text_string(database.language, key)
                .unwrap()
        };
        assert_eq!(strings.invalid_name, lookup("348"));
        assert_eq!(strings.bank_tab_premium, lookup("590"));
        assert_eq!(strings.skill_duration, lookup("314"));
        assert_eq!(strings.clan_create_conditions, lookup("98"));
        assert_eq!(
            strings.quest_delete_confirm("Birth Island"),
            lookup("501").replacen("%s", "Birth Island", 1)
        );
        Ok(())
    }

    #[test]
    #[ignore = "requires the extracted assets under rosebrowser/client/data"]
    fn local_entry_zones_4_and_20() -> Result<()> {
        let web = workspace().join("rosebrowser");
        let content = web.join("content");
        let vfs = VirtualFilesystem::new(vec![Box::new(HostFilesystemDevice::new(
            web.join("client/data"),
        ))]);
        let content = AssetDirectory::Loose(&content);
        let (zones, pvp_zones) = get_zone_list(content, local_strings()?)?;
        assert!(pvp_zones.contains(&ZoneId::new(5).unwrap()));
        assert!(!pvp_zones.contains(&ZoneId::new(20).unwrap()));
        assert!(!pvp_zones.contains(&ZoneId::new(301).unwrap()));
        let skies = get_skybox_database(content, &vfs)?;
        let effects = get_effect_database(content, &vfs)?;
        assert!(skies.get_skybox_data(SkyboxId::new(7)).is_none());
        assert!(skies.get_skybox_data(SkyboxId::new(16)).is_some());
        let effect = effects
            .get_effect(EffectId::new(6).unwrap())
            .context("effect 6")?;
        assert_eq!(effect.trail_colour_index, NonZeroUsize::new(1));
        assert_eq!(effect.trail_duration, Duration::from_millis(100));
        let eft = effects
            .get_effect_file(EffectFileId::new(1151).unwrap())
            .context("effect file 1151")?;
        assert!(vfs.exists(eft));

        for (id, file, footstep) in [
            (4, "3DDATA/MAPS/JUNON/TITLE_JPT/TITLE_JPT.ZON", 4),
            (20, "3DDATA/MAPS/JUNON/JG07/JG07.ZON", 2),
        ] {
            let zone = zones
                .get_zone(ZoneId::new(id).unwrap())
                .with_context(|| format!("zone {id}"))?;
            assert_eq!(zone.zon_file_path.path(), Path::new(file));
            assert_eq!(zone.footstep_type, Some(footstep));
            assert_eq!(zone.day_cycle, 160);
            assert_eq!(zone.skybox_id, Some(SkyboxId::new(0)));
            let zon: ZonFile = vfs.read_file(&zone.zon_file_path)?;
            if id == 20 {
                assert_eq!(zone.name, "Birth Island");
                assert!(zon
                    .event_positions
                    .iter()
                    .any(|(name, _)| name.eq_ignore_ascii_case("start")));
            }
            vfs.read_file::<ZscFile, _>(&zone.zsc_cnst_path)?;
            vfs.read_file::<ZscFile, _>(&zone.zsc_deco_path)?;
            let tile = zone.zon_file_path.path().parent().unwrap().join("32_32");
            vfs.read_file::<HimFile, _>(tile.with_extension("HIM"))?;
            vfs.read_file::<TilFile, _>(tile.with_extension("TIL"))?;
            vfs.read_file::<IfoFile, _>(tile.with_extension("IFO"))?;
            assert!(vfs.exists(zone.minimap_path.as_ref().unwrap()));
            assert!(vfs.exists(zone.background_music_day.as_ref().unwrap()));
        }
        let sky = skies.get_skybox_data(SkyboxId::new(0)).context("sky 0")?;
        assert_eq!(sky.lightmap_blend_op, 5);
        assert_eq!(sky.map_ambient_color[SkyboxState::Day], Vec4::ONE);
        vfs.read_file::<ZmsFile, _>(&sky.mesh)?;
        assert!(vfs.exists(&sky.texture_day));
        assert!(vfs.exists(&sky.texture_night));
        Ok(())
    }
}
