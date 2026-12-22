use std::{
    ffi::OsStr,
    fs::{self, OpenOptions},
    io::{self, ErrorKind, Read, Write},
    path::{Path, PathBuf},
};

use anyhow::{anyhow, ensure, Context, Result};
use clap::{value_parser, Arg, ArgGroup, Command};
use ring::{
    digest,
    rand::SystemRandom,
    signature::{Ed25519KeyPair, KeyPair},
};
use rose_desktop_launcher::{
    files::{self, StagedFile},
    manifest::{
        hex_encode, native_platform, parse_public_key, sign_manifest, validate_notes,
        verify_manifest, Artifact, Manifest, MANIFEST_FILE, MAX_ARTIFACT_BYTES, MAX_MANIFEST_BYTES,
        MAX_NOTES_BYTES, MAX_PACKS, SCHEMA_VERSION,
    },
};

const PACK_MAGIC: &[u8; 8] = b"ROSEPAK\x01";
const PATCH_MAGIC: &[u8; 8] = b"ROSEPAT\x01";
const PACK_OFFSET_FIELD: usize = PACK_MAGIC.len() + 32;
const PACK_LENGTH_FIELD: usize = PACK_OFFSET_FIELD + 8;
const PACK_HEADER_LEN: usize = PACK_LENGTH_FIELD + 4;
const PATCH_HEADER_LEN: usize = PACK_HEADER_LEN + 32;
const MAX_KEY_BYTES: u64 = 4 * 1024;

fn path_arg(name: &'static str) -> Arg<'static> {
    Arg::new(name)
        .long(name)
        .takes_value(true)
        .value_parser(value_parser!(PathBuf))
        .required(true)
}

fn text_arg(name: &'static str) -> Arg<'static> {
    Arg::new(name).long(name).takes_value(true)
}

fn cli() -> Command<'static> {
    Command::new("rose-release")
        .about("Prepare signed native desktop releases offline")
        .subcommand_required(true)
        .arg_required_else_help(true)
        .subcommand(
            Command::new("keygen")
                .about("Create an Ed25519 signing key pair without replacing existing files")
                .arg(path_arg("private-key").help(
                    "New PKCS#8 file outside any publication directory; use a private directory on Windows",
                ))
                .arg(path_arg("public-key").help("New hexadecimal public-key file")),
        )
        .subcommand(
            Command::new("prepare")
                .about("Stage an executable and asset packs, then publish their signed manifest locally")
                .arg(path_arg("private-key").help("PKCS#8 file outside the publication directory"))
                .arg(path_arg("output-dir"))
                .arg(text_arg("channel").required(true))
                .arg(text_arg("version").required(true))
                .arg(
                    text_arg("revision")
                        .value_parser(value_parser!(u64))
                        .required(true),
                )
                .arg(text_arg("platform").help("Target OS-ARCH (defaults to the native platform)"))
                .arg(path_arg("executable").help("Built desktop executable"))
                .arg(
                    path_arg("notes")
                        .required(false)
                        .value_name("FILE")
                        .help("Public release notes (UTF-8 text file, max 8 KiB)"),
                )
                .arg(
                    path_arg("pack")
                        .required(false)
                        .multiple_occurrences(true)
                        .help("Built .rpak file; repeat in mount order, with full packs before patches"),
                )
                .arg(
                    path_arg("patch")
                        .required(false)
                        .help("Append a .rpak patch to the previous signed release in the output directory"),
                )
                .arg(
                    Arg::new("reuse-packs")
                        .long("reuse-packs")
                        .help("Keep the previous signed release's pack list for an executable-only update"),
                )
                .group(
                    ArgGroup::new("pack-source")
                        .args(&["pack", "patch", "reuse-packs"])
                        .required(true),
                ),
        )
}

fn main() -> Result<()> {
    let matches = cli().get_matches();
    let (command, args) = matches.subcommand().context("missing command")?;
    let private_key = args.get_one::<PathBuf>("private-key").unwrap();
    match command {
        "keygen" => {
            let public_key = args.get_one::<PathBuf>("public-key").unwrap();
            keygen(private_key, public_key)?;
            println!(
                "Created signing key pair. Public key file: {}",
                public_key.display()
            );
        }
        "prepare" => {
            let native = native_platform();
            let output_dir = args.get_one::<PathBuf>("output-dir").unwrap();
            let revision = *args.get_one::<u64>("revision").unwrap();
            let packs = if let Some(paths) = args.get_many::<PathBuf>("pack") {
                PackSource::Explicit(paths.map(PathBuf::as_path).collect())
            } else if let Some(path) = args.get_one::<PathBuf>("patch") {
                PackSource::Patch(path)
            } else {
                PackSource::Reuse
            };
            prepare(Prepare {
                private_key,
                output_dir,
                channel: args.get_one::<String>("channel").unwrap(),
                version: args.get_one::<String>("version").unwrap(),
                revision,
                platform: args
                    .get_one::<String>("platform")
                    .map_or(native.as_str(), String::as_str),
                executable: args.get_one::<PathBuf>("executable").unwrap(),
                packs,
                notes: args.get_one::<PathBuf>("notes").map(PathBuf::as_path),
            })?;
            println!(
                "Prepared release revision {revision} in {}",
                output_dir.display()
            );
        }
        _ => unreachable!("unknown command recognized by clap"),
    }
    Ok(())
}

fn keygen(private_path: &Path, public_path: &Path) -> Result<()> {
    ensure!(private_path != public_path, "key paths must be different");
    for path in [private_path, public_path] {
        ensure!(
            metadata_if_exists(path)?.is_none(),
            "refusing to overwrite {}",
            path.display()
        );
    }

    let pkcs8 = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new())
        .map_err(|_| anyhow!("could not generate Ed25519 signing key"))?;
    let pair = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref())
        .map_err(|_| anyhow!("could not read generated Ed25519 signing key"))?;
    let public = format!("{}\n", hex_encode(pair.public_key().as_ref()));

    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut private = options
        .open(private_path)
        .with_context(|| format!("creating private signing key {}", private_path.display()))?;
    let result = private
        .write_all(pkcs8.as_ref())
        .and_then(|()| private.sync_all());
    drop(private);
    let result = result
        .with_context(|| format!("writing private signing key {}", private_path.display()))
        .and_then(|()| {
            files::write_new(public_path, public.as_bytes())
                .with_context(|| format!("creating public signing key {}", public_path.display()))
        });
    if let Err(error) = result {
        if let Err(cleanup) = fs::remove_file(private_path) {
            if cleanup.kind() != ErrorKind::NotFound {
                return Err(error.context(format!(
                    "could not remove incomplete private key: {cleanup}"
                )));
            }
        }
        return Err(error);
    }
    Ok(())
}

enum PackSource<'a> {
    Explicit(Vec<&'a Path>),
    Patch(&'a Path),
    Reuse,
}

struct Prepare<'a> {
    private_key: &'a Path,
    output_dir: &'a Path,
    channel: &'a str,
    version: &'a str,
    revision: u64,
    platform: &'a str,
    executable: &'a Path,
    packs: PackSource<'a>,
    notes: Option<&'a Path>,
}

fn prepare(options: Prepare<'_>) -> Result<()> {
    ensure!(options.revision > 0, "release revision must be positive");
    if let PackSource::Explicit(packs) = &options.packs {
        ensure!(!packs.is_empty(), "expected at least one asset pack");
        ensure!(
            packs.len() <= MAX_PACKS,
            "asset pack limit of {MAX_PACKS} exceeded; rebuild a full pack"
        );
    }

    fs::create_dir_all(options.output_dir).with_context(|| {
        format!(
            "creating publication directory {}",
            options.output_dir.display()
        )
    })?;
    let output_dir = options
        .output_dir
        .canonicalize()
        .context("resolving publication directory")?;
    let key_path = options.private_key;
    ensure!(
        fs::symlink_metadata(key_path)
            .context("inspecting private signing key")?
            .is_file(),
        "private signing key must be a regular file, not a symlink"
    );
    let key_path = key_path
        .canonicalize()
        .context("resolving private signing key")?;
    ensure!(
        !key_is_in_output(&key_path, &output_dir)?,
        "private signing key must be outside the publication directory"
    );
    let key_bytes = files::read_limited(files::open_regular(&key_path)?, MAX_KEY_BYTES)
        .context("reading private signing key")?;
    let signing_key = Ed25519KeyPair::from_pkcs8(&key_bytes)
        .map_err(|_| anyhow!("invalid Ed25519 PKCS#8 signing key"))?;
    let public_key = signing_key
        .public_key()
        .as_ref()
        .try_into()
        .context("invalid Ed25519 public key length")?;

    let _lock = files::lock_directory(&output_dir).context("locking publication directory")?;
    let manifest_path = output_dir.join(MANIFEST_FILE);
    let previous = read_previous(&manifest_path, &options, public_key)?;
    let notes = options
        .notes
        .map(|path| read_notes(path, &key_bytes))
        .transpose()?;
    let (mut packs, inputs, patch_only) = match options.packs {
        PackSource::Explicit(paths) => (Vec::new(), paths, false),
        PackSource::Patch(path) => {
            let previous = previous
                .context("--patch requires a previous signed release in the output directory")?;
            ensure!(
                previous.packs.len() < MAX_PACKS,
                "cannot append a patch at the {MAX_PACKS}-pack limit; rebuild a full pack and use --pack"
            );
            (previous.packs, vec![path], true)
        }
        PackSource::Reuse => (
            previous
                .context(
                    "--reuse-packs requires a previous signed release in the output directory",
                )?
                .packs,
            Vec::new(),
            false,
        ),
    };

    let objects = output_dir.join("objects");
    match fs::create_dir(&objects) {
        Ok(()) => (),
        Err(error) if error.kind() == ErrorKind::AlreadyExists => (),
        Err(error) => return Err(error).context("creating objects directory"),
    }
    ensure!(
        fs::symlink_metadata(&objects)?.is_dir(),
        "objects must be a directory, not a symlink"
    );

    let mut stack = PackStack::default();
    for artifact in &packs {
        let path = objects.join(&artifact.sha256);
        verify_retained_pack(&path, artifact, &mut stack)
            .with_context(|| format!("verifying retained asset pack {}", path.display()))?;
    }

    let (executable, staged_executable) =
        stage_executable(options.executable, &objects, &key_bytes)
            .with_context(|| format!("staging executable {}", options.executable.display()))?;
    let retained_count = packs.len();
    let mut staged_packs = Vec::with_capacity(inputs.len());
    for path in inputs {
        let (artifact, staged) = stage_pack(path, &objects, &mut stack, patch_only)
            .with_context(|| format!("staging asset pack {}", path.display()))?;
        packs.push(artifact);
        staged_packs.push(staged);
    }
    let manifest = Manifest {
        schema_version: SCHEMA_VERSION,
        channel: options.channel.into(),
        platform: options.platform.into(),
        version: options.version.into(),
        revision: options.revision,
        executable,
        packs,
        notes,
    };
    let bytes = sign_manifest(&manifest, &signing_key)?;
    commit_object(&objects, &manifest.executable, staged_executable)?;
    for (artifact, staged) in manifest.packs[retained_count..].iter().zip(staged_packs) {
        commit_object(&objects, artifact, staged)?;
    }
    // Readers must see the previous release until every new object is available.
    files::write_atomic(&manifest_path, &bytes).context("publishing signed manifest")
}

fn read_notes(path: &Path, key_bytes: &[u8]) -> Result<String> {
    let bytes = files::read_limited(files::open_regular(path)?, MAX_NOTES_BYTES as u64)
        .with_context(|| format!("reading release notes {}", path.display()))?;
    ensure!(
        !bytes.starts_with(key_bytes) && Ed25519KeyPair::from_pkcs8(&bytes).is_err(),
        "release notes must not contain a private key"
    );
    let notes = std::str::from_utf8(&bytes).context("release notes must be UTF-8")?;
    let notes = notes.strip_prefix('\u{feff}').unwrap_or(notes);
    // Check before trimming so forbidden controls at the edges are still rejected.
    validate_notes(notes)?;
    let notes = notes.trim().replace("\r\n", "\n").replace('\r', "\n");
    ensure!(
        !notes.lines().map(str::trim).any(|line| {
            line.starts_with("-----BEGIN ")
                && (line.ends_with("PRIVATE KEY-----") || line.ends_with("PRIVATE KEY BLOCK-----"))
        }),
        "release notes must not contain a private key"
    );
    Ok(notes)
}

fn key_is_in_output(key: &Path, output_dir: &Path) -> Result<bool> {
    if key.starts_with(output_dir) {
        return Ok(true);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // Directory identity also catches alternate spellings on case-insensitive volumes.
        let output = fs::metadata(output_dir)?;
        for ancestor in key.ancestors().skip(1) {
            let dir = fs::metadata(ancestor)?;
            if (dir.dev(), dir.ino()) == (output.dev(), output.ino()) {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

fn read_previous(
    path: &Path,
    options: &Prepare<'_>,
    public_key: &[u8; 32],
) -> Result<Option<Manifest>> {
    let Some(metadata) = metadata_if_exists(path)? else {
        return Ok(None);
    };
    ensure!(
        metadata.is_file(),
        "existing manifest is not a regular file"
    );
    let bytes = files::read_limited(files::open_regular(path)?, MAX_MANIFEST_BYTES)
        .context("reading existing manifest")?;
    let previous = verify_manifest(bytes, public_key)
        .context("refusing to replace an unverifiable existing manifest")?
        .manifest;
    ensure!(
        previous.channel == options.channel,
        "existing manifest has a different channel"
    );
    ensure!(
        previous.platform == options.platform,
        "existing manifest has a different platform"
    );
    ensure!(
        options.revision > previous.revision,
        "release revision must be greater than {}",
        previous.revision
    );
    Ok(Some(previous))
}

fn stage_executable(
    path: &Path,
    objects: &Path,
    key_bytes: &[u8],
) -> Result<(Artifact, Option<StagedFile>)> {
    let mut source = files::open_regular(path)?;
    let mut prefix = Vec::new();
    (&mut source)
        .take(MAX_KEY_BYTES + 1)
        .read_to_end(&mut prefix)?;
    // Reject key files before writing even a temporary object, including copies of the key.
    ensure!(
        !prefix.starts_with(key_bytes)
            && Ed25519KeyPair::from_pkcs8(&prefix).is_err()
            && std::str::from_utf8(&prefix)
                .ok()
                .and_then(|text| parse_public_key(text).ok())
                .is_none(),
        "executable input must not be a signing key"
    );
    stage_object(prefix.as_slice().chain(source), objects)
}

struct PackHeader {
    bytes: [u8; PATCH_HEADER_LEN],
    len: usize,
}

impl PackHeader {
    fn read(mut source: impl Read, file_size: u64) -> Result<Self> {
        let mut bytes = [0; PATCH_HEADER_LEN];
        source
            .read_exact(&mut bytes[..PACK_MAGIC.len()])
            .context("reading asset-pack magic")?;
        let len = if bytes.starts_with(PACK_MAGIC) {
            PACK_HEADER_LEN
        } else if bytes.starts_with(PATCH_MAGIC) {
            PATCH_HEADER_LEN
        } else {
            return Err(anyhow!("unsupported asset-pack format or version"));
        };
        source
            .read_exact(&mut bytes[PACK_MAGIC.len()..len])
            .context("reading asset-pack header")?;

        let index_offset = u64::from_le_bytes(
            bytes[PACK_OFFSET_FIELD..PACK_LENGTH_FIELD]
                .try_into()
                .unwrap(),
        );
        let index_len = u32::from_le_bytes(
            bytes[PACK_LENGTH_FIELD..PACK_HEADER_LEN]
                .try_into()
                .unwrap(),
        );
        ensure!(
            index_offset >= len as u64
                && index_len > 0
                && index_offset.checked_add(u64::from(index_len)) == Some(file_size),
            "invalid asset-pack index offset or length"
        );
        Ok(Self { bytes, len })
    }

    fn bytes(&self) -> &[u8] {
        &self.bytes[..self.len]
    }

    fn salt(&self) -> &[u8] {
        &self.bytes[PACK_MAGIC.len()..PACK_OFFSET_FIELD]
    }

    fn base_id(&self) -> Option<&[u8]> {
        self.bytes().get(PACK_HEADER_LEN..PATCH_HEADER_LEN)
    }
}

#[derive(Default)]
struct PackStack {
    salts: Vec<u8>,
    has_patch: bool,
}

impl PackStack {
    fn push(&mut self, header: &PackHeader) -> Result<()> {
        if let Some(base_id) = header.base_id() {
            ensure!(
                !self.salts.is_empty(),
                "an asset patch must follow at least one full pack"
            );
            let expected = digest::digest(&digest::SHA256, &self.salts);
            ensure!(
                base_id == expected.as_ref(),
                "asset patch base ID does not match the preceding pack stack (expected {}, got {})",
                hex_encode(expected.as_ref()),
                hex_encode(base_id)
            );
            self.has_patch = true;
        } else {
            ensure!(!self.has_patch, "a full pack cannot follow an asset patch");
        }
        self.salts.extend_from_slice(header.salt());
        Ok(())
    }
}

fn verify_retained_pack(path: &Path, artifact: &Artifact, stack: &mut PackStack) -> Result<()> {
    let mut source = files::open_regular(path)?;
    let size = source.metadata()?.len();
    ensure!(
        size == artifact.size,
        "incorrect size (expected {}, got {size})",
        artifact.size
    );
    let header = PackHeader::read(&mut source, size)?;
    // Hash the exact header bytes used for stack validation, without staging a copy.
    let actual = files::hash_copy(header.bytes().chain(source), io::sink(), size)?;
    ensure!(actual == *artifact, "incorrect SHA-256 or size");
    stack.push(&header)
}

fn stage_pack(
    path: &Path,
    objects: &Path,
    stack: &mut PackStack,
    patch_only: bool,
) -> Result<(Artifact, Option<StagedFile>)> {
    ensure!(
        path.extension() == Some(OsStr::new("rpak")),
        "asset pack must have the .rpak extension"
    );
    let mut source = files::open_regular(path)?;
    let size = source.metadata()?.len();
    let header = PackHeader::read(&mut source, size)?;
    ensure!(
        !patch_only || header.base_id().is_some(),
        "--patch requires an asset patch, not a full pack"
    );
    stack.push(&header)?;
    let (artifact, staged) = stage_object(header.bytes().chain(source), objects)?;
    ensure!(
        artifact.size == size,
        "asset pack changed size while staging"
    );
    Ok((artifact, staged))
}

fn stage_object(source: impl Read, objects: &Path) -> Result<(Artifact, Option<StagedFile>)> {
    let mut staged = StagedFile::new(objects)?;
    let artifact = files::hash_copy(source, staged.writer(), MAX_ARTIFACT_BYTES)?;
    let path = objects.join(&artifact.sha256);
    if let Some(metadata) = metadata_if_exists(&path)? {
        ensure!(
            metadata.is_file(),
            "existing object {} is not a regular file",
            artifact.sha256
        );
        files::verify_file(&path, &artifact)
            .with_context(|| format!("verifying existing object {}", artifact.sha256))?;
        return Ok((artifact, None));
    }
    Ok((artifact, Some(staged)))
}

fn commit_object(objects: &Path, artifact: &Artifact, staged: Option<StagedFile>) -> Result<()> {
    if let Some(staged) = staged {
        staged
            .commit(&objects.join(&artifact.sha256), false)
            .with_context(|| format!("publishing object {}", artifact.sha256))?;
    }
    Ok(())
}

fn metadata_if_exists(path: &Path) -> Result<Option<fs::Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => Ok(Some(metadata)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("inspecting {}", path.display())),
    }
}

#[cfg(test)]
mod tests {
    use ring::rand::SecureRandom;

    use super::*;

    const FULL_SALT: [u8; 32] = [1; 32];

    fn pack_bytes(salt: [u8; 32], base_id: Option<[u8; 32]>) -> Vec<u8> {
        let (magic, offset) = if base_id.is_some() {
            (b"ROSEPAT\x01", 84_u64)
        } else {
            (b"ROSEPAK\x01", 52_u64)
        };
        let index = [0; 20];
        let mut bytes = magic.to_vec();
        bytes.extend_from_slice(&salt);
        bytes.extend_from_slice(&offset.to_le_bytes());
        bytes.extend_from_slice(&(index.len() as u32).to_le_bytes());
        if let Some(base_id) = base_id {
            bytes.extend_from_slice(&base_id);
        }
        bytes.extend_from_slice(&index);
        bytes
    }

    struct Fixture {
        root: PathBuf,
        output: PathBuf,
        private: PathBuf,
        public: PathBuf,
        executable: PathBuf,
        pack: PathBuf,
    }

    impl Fixture {
        fn new() -> Self {
            let mut random = [0; 16];
            SystemRandom::new().fill(&mut random).unwrap();
            let root = std::env::temp_dir().join(format!("rose-release-{}", hex_encode(&random)));
            fs::create_dir(&root).unwrap();
            let fixture = Self {
                output: root.join("release"),
                private: root.join("private.der"),
                public: root.join("public.txt"),
                executable: root.join("game"),
                pack: root.join("game.rpak"),
                root,
            };
            keygen(&fixture.private, &fixture.public).unwrap();
            fs::write(&fixture.executable, b"test executable").unwrap();
            fs::write(&fixture.pack, pack_bytes(FULL_SALT, None)).unwrap();
            fixture
        }

        fn public_key(&self) -> [u8; 32] {
            parse_public_key(&fs::read_to_string(&self.public).unwrap()).unwrap()
        }

        fn write_pack(&self, name: &str, salt: [u8; 32], base: Option<&[[u8; 32]]>) -> PathBuf {
            let base_id = base.map(|salts| {
                digest::digest(&digest::SHA256, salts.as_flattened())
                    .as_ref()
                    .try_into()
                    .unwrap()
            });
            let path = self.root.join(name);
            fs::write(&path, pack_bytes(salt, base_id)).unwrap();
            path
        }

        fn manifest_bytes(&self) -> Vec<u8> {
            fs::read(self.output.join(MANIFEST_FILE)).unwrap()
        }

        fn published(&self) -> Manifest {
            verify_manifest(self.manifest_bytes(), &self.public_key())
                .unwrap()
                .manifest
        }

        fn object(&self, artifact: &Artifact) -> PathBuf {
            self.output.join("objects").join(&artifact.sha256)
        }

        fn object_count(&self) -> usize {
            fs::read_dir(self.output.join("objects")).unwrap().count()
        }

        fn assert_object_matches(&self, artifact: &Artifact, input: &Path) {
            let object = self.object(artifact);
            files::verify_file(&object, artifact).unwrap();
            assert_eq!(fs::read(object).unwrap(), fs::read(input).unwrap());
        }

        fn prepare<'a>(
            &'a self,
            revision: u64,
            change: impl FnOnce(&mut Prepare<'a>),
        ) -> Result<()> {
            let mut options = Prepare {
                private_key: &self.private,
                output_dir: &self.output,
                channel: "stable",
                version: "1.0.0",
                revision,
                platform: "linux-x86_64",
                executable: &self.executable,
                packs: PackSource::Explicit(vec![&self.pack]),
                notes: None,
            };
            change(&mut options);
            prepare(options)
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    fn prepare_args(extra_args: &[&str]) -> Result<clap::ArgMatches, clap::Error> {
        cli().try_get_matches_from(
            [
                "rose-release",
                "prepare",
                "--private-key",
                "private.der",
                "--output-dir",
                "release",
                "--channel",
                "stable",
                "--version",
                "1.0.0",
                "--revision",
                "2",
                "--executable",
                "game",
            ]
            .into_iter()
            .chain(extra_args.iter().copied()),
        )
    }

    fn expect_error(result: Result<()>, reason: &str) {
        let details = format!("{:#}", result.unwrap_err());
        assert!(details.contains(reason), "{details}");
    }

    #[test]
    fn cli_accepts_repeated_packs_in_input_order() {
        let matches = prepare_args(&["--pack", "base.rpak", "--pack", "extra.rpak"]).unwrap();
        let args = matches.subcommand_matches("prepare").unwrap();
        assert_eq!(args.get_one::<u64>("revision"), Some(&2));
        assert_eq!(
            args.get_many::<PathBuf>("pack")
                .unwrap()
                .cloned()
                .collect::<Vec<_>>(),
            [PathBuf::from("base.rpak"), PathBuf::from("extra.rpak")]
        );
    }

    #[test]
    fn cli_accepts_optional_notes_file() {
        let matches =
            prepare_args(&["--pack", "base.rpak", "--notes", "release notes.txt"]).unwrap();
        let args = matches.subcommand_matches("prepare").unwrap();
        assert_eq!(
            args.get_one::<PathBuf>("notes"),
            Some(&PathBuf::from("release notes.txt"))
        );
        let matches = prepare_args(&["--reuse-packs"]).unwrap();
        let args = matches.subcommand_matches("prepare").unwrap();
        assert!(args.get_one::<PathBuf>("notes").is_none());
        assert!(prepare_args(&["--reuse-packs", "--notes"]).is_err());
    }

    #[test]
    fn cli_requires_exactly_one_pack_source() {
        use clap::error::ErrorKind;

        let patch = prepare_args(&["--patch", "delta.rpak"]).unwrap();
        assert_eq!(
            patch
                .subcommand_matches("prepare")
                .unwrap()
                .get_one::<PathBuf>("patch"),
            Some(&PathBuf::from("delta.rpak"))
        );
        let reuse = prepare_args(&["--reuse-packs"]).unwrap();
        assert!(reuse
            .subcommand_matches("prepare")
            .unwrap()
            .is_present("reuse-packs"));
        assert_eq!(
            prepare_args(&[]).unwrap_err().kind(),
            ErrorKind::MissingRequiredArgument
        );
        for args in [
            &["--pack", "base.rpak", "--patch", "delta.rpak"][..],
            &["--pack", "base.rpak", "--reuse-packs"],
            &["--patch", "delta.rpak", "--reuse-packs"],
        ] {
            assert_eq!(
                prepare_args(args).unwrap_err().kind(),
                ErrorKind::ArgumentConflict
            );
        }
        assert!(prepare_args(&["--patch", "one.rpak", "--patch", "two.rpak"]).is_err());
    }

    #[test]
    fn keygen_never_overwrites_and_private_key_is_owner_only_on_unix() {
        let fixture = Fixture::new();
        let private_bytes = fs::read(&fixture.private).unwrap();
        let public_bytes = fs::read(&fixture.public).unwrap();
        let not_created = fixture.root.join("other-private.der");
        assert!(keygen(&not_created, &fixture.public).is_err());
        assert!(!not_created.exists());
        assert!(keygen(&fixture.private, &fixture.public).is_err());
        assert_eq!(fs::read(&fixture.private).unwrap(), private_bytes);
        assert_eq!(fs::read(&fixture.public).unwrap(), public_bytes);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&fixture.private).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
    }

    #[test]
    fn prepares_and_reuses_objects_but_refuses_a_bad_replacement() {
        let fixture = Fixture::new();
        let output = &fixture.output;
        let path = output.join(MANIFEST_FILE);
        fixture.prepare(1, |_| {}).unwrap();
        let first = fs::read(&path).unwrap();
        let verified = verify_manifest(first.clone(), &fixture.public_key()).unwrap();
        let exe_object = output
            .join("objects")
            .join(&verified.manifest.executable.sha256);
        let pack_object = output
            .join("objects")
            .join(&verified.manifest.packs[0].sha256);
        assert_eq!(fs::read(&exe_object).unwrap(), b"test executable");
        assert_eq!(fs::read(&pack_object).unwrap(), pack_bytes(FULL_SALT, None));

        assert!(fixture.prepare(1, |_| {}).is_err());
        assert!(fixture
            .prepare(2, |options| options.channel = "beta")
            .is_err());
        assert!(fixture
            .prepare(2, |options| options.platform = "windows-x86_64")
            .is_err());
        let other = Fixture::new();
        assert!(fixture
            .prepare(2, |options| options.private_key = &other.private)
            .is_err());
        assert_eq!(fs::read(&path).unwrap(), first);

        fixture.prepare(2, |_| {}).unwrap();
        let second = fs::read(&path).unwrap();
        let verified = verify_manifest(second.clone(), &fixture.public_key()).unwrap();
        assert_eq!(verified.manifest.revision, 2);
        assert_eq!(fs::read_dir(output.join("objects")).unwrap().count(), 2);
        fs::write(exe_object, b"corrupt object").unwrap();
        assert!(fixture.prepare(3, |_| {}).is_err());
        assert_eq!(fs::read(path).unwrap(), second);
    }

    #[test]
    fn prepares_signed_notes_and_does_not_inherit_them_on_the_next_release() {
        let fixture = Fixture::new();
        let path = fixture.root.join("notes.txt");
        fs::write(&path, "\u{feff}\r\nNew café area\r\n\t- Fixed an issue\r\n").unwrap();
        fixture
            .prepare(1, |options| options.notes = Some(&path))
            .unwrap();
        assert_eq!(
            fixture.published().notes.as_deref(),
            Some("New café area\n\t- Fixed an issue")
        );
        fixture
            .prepare(2, |options| options.packs = PackSource::Reuse)
            .unwrap();
        assert_eq!(fixture.published().notes, None);
    }

    #[test]
    fn rejects_invalid_notes_without_replacing_the_release() {
        let fixture = Fixture::new();
        fixture.prepare(1, |_| {}).unwrap();
        let previous = fixture.manifest_bytes();
        let path = fixture.root.join("notes.txt");
        for (bytes, reason) in [
            (vec![b' '; MAX_NOTES_BYTES + 1], "input exceeds"),
            (vec![0xff], "release notes must be UTF-8"),
            (b"\t\r\n".to_vec(), "release notes must not be empty"),
            (b"New release\x0c".to_vec(), "disallowed control characters"),
            (
                fs::read(&fixture.private).unwrap(),
                "release notes must not contain a private key",
            ),
            (
                b"-----BEGIN OPENSSH PRIVATE KEY-----\n...\n-----END OPENSSH PRIVATE KEY-----\n"
                    .to_vec(),
                "release notes must not contain a private key",
            ),
        ] {
            fs::write(&path, bytes).unwrap();
            expect_error(
                fixture.prepare(2, |options| options.notes = Some(&path)),
                reason,
            );
            assert_eq!(fixture.manifest_bytes(), previous);
            assert_eq!(fixture.object_count(), 2);
        }
    }

    #[test]
    fn appends_two_patches_in_order_using_only_local_retained_objects() {
        let fixture = Fixture::new();
        let salts = [FULL_SALT, [2; 32], [3; 32], [4; 32]];
        let extra = fixture.write_pack("extra.rpak", salts[1], None);
        fixture
            .prepare(1, |options| {
                options.packs = PackSource::Explicit(vec![&fixture.pack, &extra]);
            })
            .unwrap();
        let mut previous = fixture.published();
        fixture.assert_object_matches(&previous.packs[0], &fixture.pack);
        fixture.assert_object_matches(&previous.packs[1], &extra);
        fs::remove_file(&fixture.pack).unwrap();
        fs::remove_file(extra).unwrap();

        for (i, &salt) in salts.iter().enumerate().skip(2) {
            let revision = i as u64;
            let delta = fixture.write_pack("delta.rpak", salt, Some(&salts[..i]));
            fixture
                .prepare(revision, |options| {
                    options.packs = PackSource::Patch(&delta)
                })
                .unwrap();
            let release = fixture.published();
            assert_eq!(release.revision, revision);
            assert_eq!(release.packs.len(), i + 1);
            assert_eq!(&release.packs[..i], previous.packs.as_slice());
            fixture.assert_object_matches(&release.packs[i], &delta);
            assert_eq!(fixture.object_count(), 1 + release.packs.len());
            fs::remove_file(delta).unwrap();
            previous = release;
        }
    }

    #[test]
    fn rejects_patch_mismatch_and_invalid_order_without_replacing_release() {
        let fixture = Fixture::new();
        fixture.prepare(1, |_| {}).unwrap();
        let previous = fixture.manifest_bytes();
        let wrong_base = fixture.write_pack("wrong.rpak", [3; 32], Some(&[[9; 32]]));
        let delta = fixture.write_pack("delta.rpak", [3; 32], Some(&[FULL_SALT]));
        let full = fixture.write_pack("extra.rpak", [2; 32], None);
        fs::write(&fixture.executable, b"next executable").unwrap();

        for (packs, reason) in [
            (PackSource::Patch(&wrong_base), "base ID does not match"),
            (PackSource::Patch(&full), "--patch requires an asset patch"),
            (
                PackSource::Explicit(vec![&delta, &fixture.pack]),
                "must follow at least one full pack",
            ),
            (
                PackSource::Explicit(vec![&fixture.pack, &wrong_base]),
                "base ID does not match",
            ),
            (
                PackSource::Explicit(vec![&fixture.pack, &delta, &full]),
                "a full pack cannot follow an asset patch",
            ),
        ] {
            expect_error(fixture.prepare(2, |options| options.packs = packs), reason);
            assert_eq!(fixture.manifest_bytes(), previous);
            assert_eq!(fixture.object_count(), 2);
        }
    }

    #[test]
    fn explicit_stack_can_restore_older_content_at_a_higher_revision() {
        let fixture = Fixture::new();
        let delta = fixture.write_pack("delta.rpak", [2; 32], Some(&[FULL_SALT]));
        let old_stack = || PackSource::Explicit(vec![&fixture.pack, &delta]);
        fixture
            .prepare(1, |options| options.packs = old_stack())
            .unwrap();
        let old_packs = fixture.published().packs;
        let new_full = fixture.write_pack("new.rpak", [3; 32], None);
        fixture
            .prepare(2, |options| {
                options.packs = PackSource::Explicit(vec![&new_full])
            })
            .unwrap();
        assert_ne!(fixture.published().packs, old_packs);

        fixture
            .prepare(3, |options| options.packs = old_stack())
            .unwrap();
        let release = fixture.published();
        assert_eq!(release.revision, 3);
        assert_eq!(release.packs, old_packs);
    }

    #[test]
    fn reuses_pack_stack_for_an_executable_only_release() {
        let fixture = Fixture::new();
        let delta = fixture.write_pack("delta.rpak", [2; 32], Some(&[FULL_SALT]));
        fixture
            .prepare(1, |options| {
                options.packs = PackSource::Explicit(vec![&fixture.pack, &delta])
            })
            .unwrap();
        let previous = fixture.published();
        fs::remove_file(&fixture.pack).unwrap();
        fs::remove_file(delta).unwrap();
        fs::write(&fixture.executable, b"next executable").unwrap();

        fixture
            .prepare(2, |options| options.packs = PackSource::Reuse)
            .unwrap();
        let release = fixture.published();
        assert_eq!(release.revision, 2);
        assert_eq!(release.packs, previous.packs);
        assert_ne!(release.executable, previous.executable);
        fixture.assert_object_matches(&release.executable, &fixture.executable);
        assert_eq!(fixture.object_count(), 4);
    }

    #[test]
    fn incremental_modes_require_a_verified_previous_release() {
        let fixture = Fixture::new();
        let delta = fixture.write_pack("delta.rpak", [2; 32], Some(&[FULL_SALT]));
        for packs in [PackSource::Patch(&delta), PackSource::Reuse] {
            expect_error(
                fixture.prepare(1, |options| options.packs = packs),
                "requires a previous signed release",
            );
        }
        assert!(!fixture.output.join(MANIFEST_FILE).exists());
        fixture.prepare(1, |_| {}).unwrap();
        let previous = fixture.manifest_bytes();
        let other = Fixture::new();
        expect_error(
            fixture.prepare(2, |options| {
                options.packs = PackSource::Patch(&delta);
                options.private_key = &other.private;
            }),
            "unverifiable existing manifest",
        );
        expect_error(
            fixture.prepare(1, |options| options.packs = PackSource::Reuse),
            "release revision must be greater than 1",
        );
        assert_eq!(fixture.manifest_bytes(), previous);
    }

    #[test]
    fn incremental_modes_reject_missing_or_corrupt_retained_objects() {
        let fixture = Fixture::new();
        let retained = fixture.write_pack("retained.rpak", [2; 32], Some(&[FULL_SALT]));
        fixture
            .prepare(1, |options| {
                options.packs = PackSource::Explicit(vec![&fixture.pack, &retained])
            })
            .unwrap();
        let previous = fixture.manifest_bytes();
        let object = fixture.object(&fixture.published().packs[1]);
        let delta = fixture.write_pack("next.rpak", [3; 32], Some(&[FULL_SALT, [2; 32]]));
        let mut corrupted = fs::read(&object).unwrap();
        *corrupted.last_mut().unwrap() ^= 1;
        fs::write(&object, corrupted).unwrap();
        for packs in [PackSource::Patch(&delta), PackSource::Reuse] {
            expect_error(
                fixture.prepare(2, |options| options.packs = packs),
                "incorrect SHA-256",
            );
        }
        assert_eq!(fixture.object_count(), 3);

        fs::remove_file(object).unwrap();
        for packs in [PackSource::Patch(&delta), PackSource::Reuse] {
            expect_error(
                fixture.prepare(2, |options| options.packs = packs),
                "verifying retained asset pack",
            );
        }
        assert_eq!(fixture.object_count(), 2);
        assert_eq!(fixture.manifest_bytes(), previous);
    }

    #[test]
    fn patch_at_the_pack_limit_requires_a_full_rebuild() {
        let fixture = Fixture::new();
        let salts: Vec<_> = (0..MAX_PACKS).map(|i| [i as u8; 32]).collect();
        let packs: Vec<_> = salts
            .iter()
            .enumerate()
            .map(|(i, &salt)| fixture.write_pack(&format!("full-{i}.rpak"), salt, None))
            .collect();
        fixture
            .prepare(1, |options| {
                options.packs = PackSource::Explicit(packs.iter().map(PathBuf::as_path).collect());
            })
            .unwrap();
        let previous = fixture.manifest_bytes();
        let delta = fixture.write_pack("delta.rpak", [255; 32], Some(&salts));
        expect_error(
            fixture.prepare(2, |options| options.packs = PackSource::Patch(&delta)),
            "rebuild a full pack and use --pack",
        );
        assert_eq!(fixture.manifest_bytes(), previous);
        assert_eq!(fixture.object_count(), MAX_PACKS + 1);
    }

    #[test]
    fn rejects_truncated_headers_and_invalid_index_ranges() {
        let fixture = Fixture::new();
        let mut overflow = pack_bytes(FULL_SALT, None);
        overflow[40..48].copy_from_slice(&u64::MAX.to_le_bytes());
        let mut overlap = pack_bytes([2; 32], Some([0; 32]));
        overlap[40..48].copy_from_slice(&52_u64.to_le_bytes());
        overlap[48..52].copy_from_slice(&52_u32.to_le_bytes());
        for (bytes, reason) in [
            (b"ROSEPAK\x01".to_vec(), "reading asset-pack header"),
            (overlap[..83].to_vec(), "reading asset-pack header"),
            (overflow, "invalid asset-pack index offset or length"),
            (overlap, "invalid asset-pack index offset or length"),
        ] {
            fs::write(&fixture.pack, bytes).unwrap();
            expect_error(fixture.prepare(1, |_| {}), reason);
        }
        assert!(!fixture.output.join(MANIFEST_FILE).exists());
        assert_eq!(fixture.object_count(), 0);
    }

    #[test]
    fn rejects_bad_packs_and_signing_key_inputs_without_publishing() {
        let fixture = Fixture::new();
        let output = &fixture.output;
        let key_copy = fixture.root.join("key-copy");
        fs::copy(&fixture.private, &key_copy).unwrap();
        assert!(fixture
            .prepare(1, |options| options.executable = &key_copy)
            .is_err());
        let inside_key = output.join("private.der");
        fs::rename(&fixture.private, &inside_key).unwrap();
        assert!(fixture
            .prepare(1, |options| options.private_key = &inside_key)
            .is_err());
        fs::rename(inside_key, &fixture.private).unwrap();

        fs::write(&fixture.pack, b"ROSEPAK\x02wrong version").unwrap();
        assert!(fixture.prepare(1, |_| {}).is_err());
        assert!(!output.join(MANIFEST_FILE).exists());
        assert_eq!(fs::read_dir(output.join("objects")).unwrap().count(), 0);
    }
}
