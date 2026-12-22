use std::sync::Arc;

use anyhow::{Context, Result};
use rose_data::{
    CharacterMotionDatabase, CharacterMotionDatabaseOptions, ItemDatabase, JobClassDatabase,
    NpcDatabase, NpcDatabaseOptions, QuestDatabase, SkillDatabase, SoundData, SoundDatabase,
    SoundId, StatusEffectDatabase, StringDatabase,
};
use rose_data_json::{
    full_catalog_to_character_motion_database, full_catalog_to_item_database,
    full_catalog_to_job_class_database, full_catalog_to_npc_database, full_catalog_to_quest_data,
    full_catalog_to_quest_triggers, full_catalog_to_skill_database,
    full_catalog_to_status_effect_database, full_catalog_to_string_database, FullSoundCatalog,
};
use rose_file_readers::{VfsPathBuf, VirtualFilesystem};

use crate::asset_source::AssetDirectory;

/// Shared JSON catalogs converted to the native databases used by `GameData`.
pub struct SharedCatalogs {
    pub string_database: Arc<StringDatabase>,
    pub items: Arc<ItemDatabase>,
    pub npcs: Arc<NpcDatabase>,
    pub skills: Arc<SkillDatabase>,
    pub character_motion_database: Arc<CharacterMotionDatabase>,
    pub job_class: Arc<JobClassDatabase>,
    pub quests: Arc<QuestDatabase>,
    pub status_effects: Arc<StatusEffectDatabase>,
    pub sounds: Arc<SoundDatabase>,
}

impl SharedCatalogs {
    /// The VFS supplies the NPC motion mapping (`3DDATA/NPC/LIST_NPC.CHR`),
    /// but no ZMO frame data is loaded.
    pub fn load(dir: AssetDirectory<'_>, vfs: &VirtualFilesystem) -> Result<Self> {
        let string_database = Arc::new(full_catalog_to_string_database(
            dir.read_json("string_tables.json")?,
        ));
        let items =
            full_catalog_to_item_database(dir.read_json("items.json")?, string_database.clone());
        let npcs = full_catalog_to_npc_database(
            dir.read_json("npcs.json")?,
            string_database.clone(),
            vfs,
            &NpcDatabaseOptions {
                load_frame_data: false,
            },
        )
        .with_context(|| {
            format!(
                "failed to build NPC database from {} using 3DDATA/NPC/LIST_NPC.CHR",
                dir.describe("npcs.json")
            )
        })?;
        let skills =
            full_catalog_to_skill_database(dir.read_json("skills.json")?, string_database.clone());
        let character_motion_database = full_catalog_to_character_motion_database(
            dir.read_json("character_motions.json")?,
            vfs,
            &CharacterMotionDatabaseOptions {
                load_frame_data: false,
            },
        );
        let job_class = full_catalog_to_job_class_database(
            dir.read_json("job_classes.json")?,
            string_database.clone(),
        );
        let quest_triggers = full_catalog_to_quest_triggers(dir.read_json("quest_scripts.json")?);
        let quests = full_catalog_to_quest_data(dir.read_json("quest_data.json")?, quest_triggers);
        let status_effects = full_catalog_to_status_effect_database(
            dir.read_json("status_effects.json")?,
            string_database.clone(),
        );
        let sounds =
            sound_database_from_catalog(dir.read_json("sounds.json")?).with_context(|| {
                format!(
                    "failed to build sound database from {}",
                    dir.describe("sounds.json")
                )
            })?;

        Ok(Self {
            string_database,
            items: Arc::new(items),
            npcs: Arc::new(npcs),
            skills: Arc::new(skills),
            character_motion_database: Arc::new(character_motion_database),
            job_class: Arc::new(job_class),
            quests: Arc::new(quests),
            status_effects: Arc::new(status_effects),
            sounds: Arc::new(sounds),
        })
    }
}

fn sound_database_from_catalog(catalog: FullSoundCatalog) -> Result<SoundDatabase> {
    let mut sounds = Vec::with_capacity(catalog.sounds.len());
    for (index, row) in catalog.sounds.into_iter().enumerate() {
        let sound = if let Some(row) = row {
            let id = u16::try_from(index)
                .ok()
                .and_then(SoundId::new)
                .with_context(|| format!("sound row {index} cannot be represented as a SoundId"))?;
            Some(SoundData {
                id,
                path: VfsPathBuf::new(&row.path),
                max_mix_count: row.max_mix_count,
            })
        } else {
            None
        };
        sounds.push(sound);
    }

    let sound_ids = |ids: Vec<Option<u16>>| {
        ids.into_iter()
            .map(|id| id.and_then(SoundId::new))
            .collect()
    };
    Ok(SoundDatabase::new(
        sounds,
        sound_ids(catalog.step_sounds),
        catalog.step_sound_zone_types,
        sound_ids(catalog.hit_sounds),
        catalog.hit_sound_material_types,
    ))
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    const SOUNDS_JSON: &str = r#"{
        "format_version": 1,
        "sounds": [null, {"path": "Sound\\hit.wav", "max_mix_count": 4}, null,
                   {"path": "Sound\\step.wav"}, null],
        "step_sound_zone_types": 2,
        "step_sounds": [null, null, null, 3],
        "hit_sound_material_types": 3,
        "hit_sounds": [null, null, null, null, 1, null]
    }"#;

    #[test]
    fn sounds_preserve_ids_paths_and_lookup_tables() -> Result<()> {
        let sounds = sound_database_from_catalog(serde_json::from_str(SOUNDS_JSON)?)?;
        assert_eq!(sounds.len(), 5);
        assert!(sounds.get_sound(SoundId::new(2).unwrap()).is_none());

        let step = sounds.get_step_sound(1, 1).unwrap();
        assert_eq!(step.id.get(), 3);
        assert_eq!(step.path.path(), Path::new("SOUND/STEP.WAV"));
        assert!(sounds.get_step_sound(1, 0).is_none());

        let hit = sounds.get_hit_sound(1, 1).unwrap();
        assert_eq!(hit.id.get(), 1);
        assert_eq!(hit.max_mix_count, 4);
        Ok(())
    }

    #[test]
    fn sound_cannot_occupy_reserved_row_zero() -> Result<()> {
        let mut catalog: FullSoundCatalog = serde_json::from_str(SOUNDS_JSON)?;
        catalog.sounds.swap(0, 1);
        let error = sound_database_from_catalog(catalog).unwrap_err();
        assert!(error.to_string().contains("sound row 0"));
        Ok(())
    }
}
