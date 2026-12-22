use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

use anyhow::{ensure, Context, Result};
use clap::{value_parser, Arg, Command};
use rose_asset_pack::{
    create_pack, create_patch, generate_key, read_key, AssetPackSet, EncryptedAssetPack,
    CLIENT_CATALOGS_PREFIX, ITEM_ICON_SHEETS_PREFIX, NATIVE_PREFIX, SHARED_CATALOGS_PREFIX,
};

// Only client-consumed exports, not the complete shared/server data directory.
const SHARED_CATALOGS: &[&str] = &[
    "character_motions.json",
    "items.json",
    "job_classes.json",
    "mounts.json",
    "npcs.json",
    "pets.json",
    "products.json",
    "quest_data.json",
    "quest_scripts.json",
    "rides.json",
    "skills.json",
    "sounds.json",
    "status_effects.json",
    "string_tables.json",
];
const CLIENT_CATALOGS: &[&str] = &["list_effect.json", "list_sky.json", "list_zone.json"];
const LEGACY_EXTENSIONS: &[&str] = &[
    "3DS", "BMP", "CHR", "CON", "CUR", "DAT", "DDS", "EFT", "HIM", "HLP", "ICO", "ID", "IFO",
    "JPEG", "JPG", "LIT", "LOD", "LST", "LTB", "MOV", "MRP", "OGG", "PNG", "PTL", "STB", "STL",
    "TBL", "TGA", "TIL", "TSI", "WAV", "XML", "ZCA", "ZMD", "ZMO", "ZMS", "ZON", "ZSC",
];

const PARTS: [&str; 8] = [
    "all",
    "maps",
    "avatars",
    "effects",
    "sound",
    "interface",
    "catalogs",
    "base",
];

type Inputs = Vec<(String, PathBuf)>;

fn file_arg(name: &'static str) -> Arg<'static> {
    Arg::new(name)
        .long(name)
        .takes_value(true)
        .value_parser(value_parser!(PathBuf))
}

fn cli() -> Command<'static> {
    Command::new("rose-pack")
        .about("Build the prototype encrypted asset pack for the native desktop client")
        .subcommand_required(true)
        .arg_required_else_help(true)
        .subcommand(
            Command::new("keygen")
                .about("Create a new local prototype key (32 raw bytes)")
                .arg(file_arg("output").required(true)),
        )
        .subcommand(
            Command::new("build")
                .about("Package the native client assets or build a delta from a previous snapshot")
                .arg(file_arg("key").required(true))
                .arg(file_arg("output").required(true))
                .arg(file_arg("patch-from").multiple_occurrences(true).help(
                    "Write only changed, added, or deleted assets. Repeat for every previous pack in mount order",
                ))
                .arg(
                    Arg::new("part")
                        .long("part")
                        .takes_value(true)
                        .value_parser(PARTS)
                        .default_value("all")
                        .help("Select a partition of the curated native assets"),
                )
                .arg(file_arg("client-root").default_value("../rosebrowser"))
                .arg(file_arg("data-path").help("Override client/data under --client-root"))
                .arg(
                    file_arg("shared-catalogs")
                        .default_value("../rose-offline/rose-data-json/content"),
                )
                .arg(file_arg("native-src").default_value("src")),
        )
        .subcommand(
            Command::new("verify")
                .about("Authenticate all entries without extracting them")
                .arg(file_arg("key").required(true))
                .arg(file_arg("pack").required(true)),
        )
}

fn main() -> Result<()> {
    let matches = cli().get_matches();
    let (command, args) = matches.subcommand().context("missing command")?;
    match command {
        "keygen" => {
            let output = args.get_one::<PathBuf>("output").unwrap();
            generate_key(output).with_context(|| format!("creating key {}", output.display()))?;
            println!("Created local key file {}", output.display());
        }
        "build" => {
            let output = args.get_one::<PathBuf>("output").unwrap();
            let key_path = args.get_one::<PathBuf>("key").context("missing key path")?;
            let part = args.get_one::<String>("part").unwrap();
            let patch_from = args.get_many::<PathBuf>("patch-from");
            ensure!(
                patch_from.is_none() || part == "all",
                "--patch-from requires the complete asset snapshot (--part all)"
            );
            let key = read_key(key_path)
                .with_context(|| format!("reading key {}", key_path.display()))?;
            let client_root = args.get_one::<PathBuf>("client-root").unwrap();
            let default_data_path = client_root.join("client/data");
            let inputs = desktop_inputs(
                args.get_one::<PathBuf>("data-path")
                    .unwrap_or(&default_data_path),
                client_root,
                args.get_one::<PathBuf>("shared-catalogs").unwrap(),
                args.get_one::<PathBuf>("native-src").unwrap(),
            )?;
            let inputs = select_part(inputs, part)?;
            if let Some(paths) = patch_from {
                let base = AssetPackSet::open(paths.map(PathBuf::as_path), &key)
                    .context("reading previous asset snapshot")?;
                let stats = create_patch(output, &key, &base, inputs)
                    .with_context(|| format!("creating patch {}", output.display()))?;
                if stats.is_empty() {
                    println!("No asset changes; no patch was created. Reuse the previous packs.");
                } else {
                    println!(
                        "Patched {} added, {} modified and {} deleted assets into {} ({} bytes)",
                        stats.added,
                        stats.modified,
                        stats.removed,
                        output.display(),
                        fs::metadata(output)?.len()
                    );
                }
            } else {
                let count = inputs.len();
                create_pack(output, &key, inputs)
                    .with_context(|| format!("creating pack {}", output.display()))?;
                println!("Packed {count} assets into {}", output.display());
            }
        }
        "verify" => {
            let key_path = args.get_one::<PathBuf>("key").unwrap();
            let key = read_key(key_path)
                .with_context(|| format!("reading key {}", key_path.display()))?;
            let path = args.get_one::<PathBuf>("pack").unwrap();
            let pack = EncryptedAssetPack::open(path, &key)
                .with_context(|| format!("opening pack {}", path.display()))?;
            let count = pack.verify_all()?;
            println!("Verified {count} assets in {}", path.display());
        }
        _ => unreachable!("unknown command recognized by clap"),
    }
    Ok(())
}

fn select_part(mut inputs: Inputs, part: &str) -> Result<Inputs> {
    if part != "all" {
        inputs.retain(|(path, _)| asset_part(path) == part);
    }
    ensure!(!inputs.is_empty(), "no curated assets for --part {part}");
    Ok(inputs)
}

fn asset_part(path: &str) -> &'static str {
    // Curated paths use `/`; fold case like the native VFS and match whole components.
    let normalized = path.to_uppercase();
    let mut components = normalized.split('/');
    match (components.next(), components.next()) {
        (
            Some("3DDATA"),
            Some(
                "MAPS" | "JUNON" | "LUNAR" | "ELDEON" | "ORO" | "SKAAJ" | "KARKIA" | "TERRAIN"
                | "ENVOBJ",
            ),
        ) => "maps",
        (Some("3DDATA"), Some("AVATAR" | "NPC" | "PET" | "PAT" | "ITEM" | "WEAPON" | "SUBWPN")) => {
            "avatars"
        }
        (Some("3DDATA"), Some("EFFECT")) => "effects",
        (Some("SOUND"), _) => "sound",
        (Some("3DDATA"), Some("CONTROL"))
        | (Some("RES"), _)
        | (Some("ROSEPORTAL"), Some("ICONS" | "NATIVE")) => "interface",
        (Some("ROSEPORTAL"), Some("CATALOGS")) => "catalogs",
        _ => "base",
    }
}

fn desktop_inputs(data: &Path, web: &Path, shared: &Path, native: &Path) -> Result<Inputs> {
    let mut inputs = Vec::new();
    let zones = data.join("3DDATA");
    collect_files(&mut inputs, &zones, "3DDATA", LEGACY_EXTENSIONS, true)?;
    ensure!(
        !inputs.is_empty(),
        "no usable legacy assets in {}",
        zones.display()
    );
    for root in ["CAMERAS", "ETC", "RES", "SOUND"] {
        let dir = data.join(root);
        if dir.try_exists()? {
            collect_files(&mut inputs, &dir, root, LEGACY_EXTENSIONS, true)?;
        }
    }

    for name in SHARED_CATALOGS {
        add_file(
            &mut inputs,
            SHARED_CATALOGS_PREFIX,
            name,
            shared.join(name),
            false,
        )?;
    }
    add_file(
        &mut inputs,
        SHARED_CATALOGS_PREFIX,
        "achievements.json",
        shared.join("achievements.json"),
        true,
    )?;
    for name in CLIENT_CATALOGS {
        add_file(
            &mut inputs,
            CLIENT_CATALOGS_PREFIX,
            name,
            web.join("content").join(name),
            false,
        )?;
    }
    if let Some(server_root) = shared.parent().and_then(Path::parent) {
        add_file(
            &mut inputs,
            SHARED_CATALOGS_PREFIX,
            "tips.json",
            server_root.join("tips.json"),
            true,
        )?;
    }

    let icon_dir = web.join("client/img/icons");
    for number in 15..=99 {
        let name = format!("ICON{number:02}.png");
        add_file(
            &mut inputs,
            ITEM_ICON_SHEETS_PREFIX,
            &name,
            icon_dir.join(&name),
            true,
        )?;
    }

    add_file(
        &mut inputs,
        NATIVE_PREFIX,
        "fonts/Ubuntu-M.ttf",
        native.join("fonts/Ubuntu-M.ttf"),
        false,
    )?;
    let guide_name = "rosebrowser_features/guide/lessons.en.json";
    add_file(
        &mut inputs,
        NATIVE_PREFIX,
        guide_name,
        native.join(guide_name),
        false,
    )?;
    add_file(
        &mut inputs,
        NATIVE_PREFIX,
        "instance-map-layouts.json",
        web.join("client/js/maps/instance-map-layouts.json"),
        false,
    )?;
    for (subdir, extensions) in [
        ("render/shaders", &["WGSL"][..]),
        ("rmlui/documents", &["RML", "RCSS", "TGA"][..]),
    ] {
        collect_files(
            &mut inputs,
            &native.join(subdir),
            &format!("{NATIVE_PREFIX}/{subdir}"),
            extensions,
            false,
        )?;
    }
    Ok(inputs)
}

fn add_file(
    inputs: &mut Inputs,
    prefix: &str,
    name: &str,
    path: PathBuf,
    optional: bool,
) -> Result<()> {
    match fs::symlink_metadata(&path) {
        Ok(metadata) => ensure!(
            metadata.is_file(),
            "not a regular input file: {}",
            path.display()
        ),
        Err(error) if optional && error.kind() == ErrorKind::NotFound => return Ok(()),
        Err(error) => {
            return Err(error).with_context(|| format!("reading input file {}", path.display()))
        }
    }
    inputs.push((format!("{prefix}/{name}"), path));
    Ok(())
}

fn collect_files(
    inputs: &mut Inputs,
    dir: &Path,
    prefix: &str,
    extensions: &[&str],
    recurse: bool,
) -> Result<()> {
    let entries =
        fs::read_dir(dir).with_context(|| format!("scanning assets in {}", dir.display()))?;
    for entry in entries {
        let entry = entry?;
        let filename = entry.file_name();
        let name = filename.to_str().context("non-UTF-8 asset path")?;
        if name.starts_with('.') {
            continue;
        }
        let kind = entry.file_type()?;
        if kind.is_dir() && recurse {
            collect_files(
                inputs,
                &entry.path(),
                &format!("{prefix}/{name}"),
                extensions,
                true,
            )?;
        } else if let Some(extension) = Path::new(name).extension().and_then(|value| value.to_str())
        {
            if extensions
                .iter()
                .any(|allowed| extension.eq_ignore_ascii_case(allowed))
            {
                ensure!(
                    kind.is_file(),
                    "not a regular input file: {}",
                    entry.path().display()
                );
                inputs.push((format!("{prefix}/{name}"), entry.path()));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_part_defaults_to_all_and_rejects_unknown_parts() {
        let build = [
            "rose-pack",
            "build",
            "--key",
            "test key",
            "--output",
            "game pack",
        ];
        let matches = cli().try_get_matches_from(build).unwrap();
        assert_eq!(
            matches
                .subcommand_matches("build")
                .unwrap()
                .get_one::<String>("part")
                .map(String::as_str),
            Some("all")
        );
        for part in PARTS {
            let matches = cli()
                .try_get_matches_from(build.into_iter().chain(["--part", part]))
                .unwrap();
            assert_eq!(
                matches
                    .subcommand_matches("build")
                    .unwrap()
                    .get_one::<String>("part")
                    .map(String::as_str),
                Some(part)
            );
        }
        assert!(cli()
            .try_get_matches_from(build.into_iter().chain(["--part", "unknown"]))
            .is_err());
    }

    #[test]
    fn parts_partition_curated_paths_by_whole_components() {
        let cases = [
            ("3ddata/Maps/zone/file.ifo", "maps"),
            ("3ddata/Junon/file.zon", "maps"),
            ("3ddata/Lunar/file.zon", "maps"),
            ("3ddata/Eldeon/file.zon", "maps"),
            ("3ddata/Oro/file.zon", "maps"),
            ("3ddata/Skaaj/file.zon", "maps"),
            ("3ddata/Karkia/file.zon", "maps"),
            ("3ddata/Terrain/file.dds", "maps"),
            ("3ddata/EnvObj/file.zsc", "maps"),
            ("3ddata/Avatar/file.zsc", "avatars"),
            ("3ddata/Npc/file.zsc", "avatars"),
            ("3ddata/Pet/file.zsc", "avatars"),
            ("3ddata/Pat/file.zsc", "avatars"),
            ("3ddata/ıtem/file.zsc", "avatars"),
            ("3ddata/Weapon/file.zsc", "avatars"),
            ("3ddata/SubWpn/file.zsc", "avatars"),
            ("3ddata/effect/file.eft", "effects"),
            ("sound/bgm/file.ogg", "sound"),
            ("3ddata/control/file.xml", "interface"),
            ("res/file.dds", "interface"),
            ("roseportal/icons/ICON15.png", "interface"),
            ("roseportal/native/fonts/Ubuntu-M.ttf", "interface"),
            ("roseportal/catalogs/shared/items.json", "catalogs"),
            ("roseportal/catalogs/client/list_zone.json", "catalogs"),
            ("3ddata/stb/file.stb", "base"),
            ("3ddata/maps_extra/file.zon", "base"),
            ("3ddata/sound/file.wav", "base"),
            ("etc/maps/file.zon", "base"),
            ("cameras/file.zmo", "base"),
        ];
        let inputs: Inputs = cases
            .iter()
            .map(|&(path, _)| (path.to_owned(), PathBuf::from("fixture")))
            .collect();
        assert_eq!(select_part(inputs.clone(), "all").unwrap(), inputs);
        for part in PARTS.into_iter().filter(|&part| part != "all") {
            let selected = select_part(inputs.clone(), part).unwrap();
            let paths: Vec<_> = selected.iter().map(|(path, _)| path.as_str()).collect();
            let expected: Vec<_> = cases
                .iter()
                .filter_map(|&(path, expected_part)| (part == expected_part).then_some(path))
                .collect();
            assert_eq!(paths, expected, "{part}");
        }
    }

    #[test]
    fn requesting_an_empty_part_fails() {
        let inputs = vec![("3DDATA/STB/ITEMS.STB".into(), "fixture".into())];
        assert!(select_part(inputs, "maps").is_err());
    }

    #[test]
    fn patch_build_keeps_the_order_of_previous_packs() {
        let matches = cli()
            .try_get_matches_from([
                "rose-pack",
                "build",
                "--key",
                "asset.key",
                "--output",
                "patch2.rpak",
                "--patch-from",
                "game.rpak",
                "--patch-from",
                "patch1.rpak",
            ])
            .unwrap();
        let paths = matches
            .subcommand_matches("build")
            .unwrap()
            .get_many::<PathBuf>("patch-from")
            .unwrap()
            .cloned()
            .collect::<Vec<_>>();
        assert_eq!(
            paths,
            [PathBuf::from("game.rpak"), PathBuf::from("patch1.rpak")]
        );
    }

    #[test]
    fn commands_accept_file_paths() {
        let keygen = cli()
            .try_get_matches_from(["rose-pack", "keygen", "--output", "test key"])
            .unwrap();
        assert_eq!(
            keygen
                .subcommand_matches("keygen")
                .unwrap()
                .get_one::<PathBuf>("output"),
            Some(&PathBuf::from("test key")),
        );
        for (command, path_arg) in [("build", "--output"), ("verify", "--pack")] {
            assert!(cli()
                .try_get_matches_from([
                    "rose-pack",
                    command,
                    "--key",
                    "test key",
                    path_arg,
                    "game pack"
                ])
                .is_ok());
        }
    }
}
