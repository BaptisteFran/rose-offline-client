use std::{
    env::consts::EXE_SUFFIX,
    fs::{self, File},
    io::ErrorKind,
    path::{Path, PathBuf},
    sync::Mutex,
};

use anyhow::{anyhow, ensure, Context, Result};

use crate::{
    files::{
        hash_copy_with_progress, lock_directory, open_regular, read_limited, verify_file,
        write_atomic, StagedFile,
    },
    manifest::{
        verify_manifest, Artifact, Manifest, VerifiedManifest, MANIFEST_FILE, MAX_MANIFEST_BYTES,
    },
    source::ReleaseSource,
};

const INSTALLED_FILE: &str = "installed.json";

#[derive(Debug)]
pub struct Installation {
    installed: PathBuf,
    executables: PathBuf,
    packs: PathBuf,
    channel: String,
    platform: String,
    minimum_revision: u64,
    public_key: [u8; 32],
    updating: Mutex<()>,
    _lock: File,
}

#[derive(Debug)]
pub struct InstalledRelease {
    pub manifest: Manifest,
    pub executable: PathBuf,
    pub packs: Vec<PathBuf>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum UpdateProgress<'a> {
    Release(&'a Manifest),
    CheckingCache,
    /// Bytes copied so far out of the signed size of all missing artifacts.
    Downloading {
        received: u64,
        total: u64,
    },
    CheckingGame,
}

impl Installation {
    pub fn open(
        root: &Path,
        channel: &str,
        platform: &str,
        minimum_revision: u64,
        public_key: &[u8; 32],
    ) -> Result<Self> {
        // Strip trailing separators and `.` before checking the root for symlinks.
        let root: PathBuf = root.components().collect();
        ensure!(!root.as_os_str().is_empty(), "empty installation root");
        create_directory(&root, true)?;
        let root = root
            .canonicalize()
            .with_context(|| format!("resolving installation root {}", root.display()))?;
        let lock = lock_directory(&root)
            .with_context(|| format!("locking installation {}", root.display()))?;

        let cache = root.join("cache");
        let executables = cache.join("bin");
        let packs = cache.join("packs");
        for dir in [&cache, &executables, &packs] {
            create_directory(dir, false)?;
        }

        Ok(Self {
            installed: root.join(INSTALLED_FILE),
            executables,
            packs,
            channel: channel.to_owned(),
            platform: platform.to_owned(),
            minimum_revision,
            public_key: *public_key,
            updating: Mutex::new(()),
            _lock: lock,
        })
    }

    pub fn update(
        &self,
        source: &impl ReleaseSource,
        preflight: impl FnOnce(&InstalledRelease) -> Result<()>,
    ) -> Result<InstalledRelease> {
        self.update_with_progress(source, preflight, |_| {})
    }

    /// Reports progress synchronously under the update lock. Only a successful
    /// return indicates the release is ready to use.
    pub fn update_with_progress(
        &self,
        source: &impl ReleaseSource,
        preflight: impl FnOnce(&InstalledRelease) -> Result<()>,
        mut on_progress: impl FnMut(UpdateProgress<'_>),
    ) -> Result<InstalledRelease> {
        // The directory lock excludes other handles, not updates sharing this handle.
        let _update = self
            .updating
            .try_lock()
            .map_err(|error| anyhow!("cannot start installation update: {error}"))?;
        let bytes = source
            .manifest()
            .with_context(|| format!("fetching {MANIFEST_FILE}"))?;
        let remote = self
            .verify_scope(bytes)
            .context("verifying remote release manifest")?;
        self.check_floor(&remote.manifest)?;

        let mut unchanged = false;
        if let Some(active) = self.read_active()? {
            let revision = remote.manifest.revision;
            ensure!(
                revision >= active.manifest.revision,
                "refusing release downgrade from revision {} to {revision}",
                active.manifest.revision
            );
            unchanged = revision == active.manifest.revision;
            ensure!(
                !unchanged || remote.manifest == active.manifest,
                "conflicting release manifest at revision {revision}"
            );
        }

        on_progress(UpdateProgress::Release(&remote.manifest));
        if unchanged {
            return self.resolve_release(remote.manifest, None, on_progress);
        }

        let envelope = remote.bytes().to_vec();
        let release = self.resolve_release(remote.manifest, Some(source), &mut on_progress)?;
        on_progress(UpdateProgress::CheckingGame);
        preflight(&release).context("release preflight failed")?;
        write_atomic(&self.installed, &envelope).with_context(|| {
            format!("activating release revision {}", release.manifest.revision)
        })?;
        Ok(release)
    }

    pub fn current(&self) -> Result<InstalledRelease> {
        let active = self.read_active()?.context("no installed release")?;
        self.check_floor(&active.manifest)?;
        self.resolve_release(active.manifest, None, |_| {})
    }

    fn verify_scope(&self, bytes: Vec<u8>) -> Result<VerifiedManifest> {
        let verified = verify_manifest(bytes, &self.public_key)?;
        ensure!(
            verified.manifest.channel == self.channel
                && verified.manifest.platform == self.platform,
            "release is for {}/{}, expected {}/{}",
            verified.manifest.channel,
            verified.manifest.platform,
            self.channel,
            self.platform
        );
        Ok(verified)
    }

    fn check_floor(&self, manifest: &Manifest) -> Result<()> {
        ensure!(
            manifest.revision >= self.minimum_revision,
            "release revision {} is below minimum revision {}",
            manifest.revision,
            self.minimum_revision
        );
        Ok(())
    }

    fn read_active(&self) -> Result<Option<VerifiedManifest>> {
        if !regular_file_exists(&self.installed)? {
            return Ok(None);
        }
        let file = open_regular(&self.installed).context("opening installed manifest")?;
        let bytes = read_limited(file, MAX_MANIFEST_BYTES).context("reading installed manifest")?;
        // An older signed manifest is still the rollback baseline when the floor is raised.
        self.verify_scope(bytes)
            .map(Some)
            .context("verifying installed manifest")
    }

    fn resolve_release(
        &self,
        manifest: Manifest,
        source: Option<&dyn ReleaseSource>,
        mut on_progress: impl FnMut(UpdateProgress<'_>),
    ) -> Result<InstalledRelease> {
        on_progress(UpdateProgress::CheckingCache);
        let executable = self
            .executables
            .join(format!("{}{EXE_SUFFIX}", manifest.executable.sha256));
        let packs: Vec<_> = manifest
            .packs
            .iter()
            .map(|pack| self.packs.join(format!("{}.rpak", pack.sha256)))
            .collect();
        let objects = std::iter::once((&executable, &manifest.executable, true)).chain(
            packs
                .iter()
                .zip(&manifest.packs)
                .map(|(path, pack)| (path, pack, false)),
        );

        // Plan from metadata only, so validation and per-artifact commits stay in order.
        let mut total = 0;
        let plan: Vec<_> = objects
            .map(|(path, expected, executable)| {
                let missing = source.is_some()
                    && matches!(path.symlink_metadata(), Err(error) if error.kind() == ErrorKind::NotFound);
                if missing {
                    total += expected.size;
                }
                (path, expected, executable, missing)
            })
            .collect();

        let mut received = 0;
        for (path, expected, executable, was_missing) in plan {
            let checking = || {
                let kind = if executable { "executable" } else { "pack" };
                format!("checking {kind} {}", path.display())
            };
            let missing = !regular_file_exists(path).with_context(checking)?;
            ensure!(
                source.is_none() || missing == was_missing,
                "cache entry changed during update: {}",
                path.display()
            );
            if !missing {
                verify_file(path, expected)
                    .context("verifying cached artifact")
                    .with_context(checking)?;
                continue;
            }

            let source = source
                .context("installed artifact is missing")
                .with_context(checking)?;
            if received == 0 {
                on_progress(UpdateProgress::Downloading { received, total });
            }
            download_artifact(path, expected, executable, source, |copied| {
                received += copied;
                on_progress(UpdateProgress::Downloading { received, total });
            })
            .with_context(checking)?;
        }
        Ok(InstalledRelease {
            manifest,
            executable,
            packs,
        })
    }
}

fn download_artifact(
    path: &Path,
    expected: &Artifact,
    executable: bool,
    source: &dyn ReleaseSource,
    on_copied: impl FnMut(u64),
) -> Result<()> {
    let dir = path.parent().context("missing artifact cache directory")?;
    let mut staged = StagedFile::new(dir).context("staging artifact")?;
    let reader = source
        .artifact(expected)
        .context("opening artifact source")?;
    let actual = hash_copy_with_progress(reader, staged.writer(), expected.size, on_copied)
        .context("streaming artifact")?;
    ensure!(
        actual.sha256 == expected.sha256 && actual.size == expected.size,
        "downloaded artifact does not match signed size and SHA-256"
    );
    ensure!(
        !regular_file_exists(path)?,
        "cache entry appeared during download: {}",
        path.display()
    );
    staged
        .commit(path, executable)
        .context("committing artifact")
}

fn create_directory(path: &Path, recursive: bool) -> Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(recursive);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    match builder.create(path) {
        Ok(()) => (),
        Err(error) if error.kind() == ErrorKind::AlreadyExists => (),
        Err(error) => return Err(error).with_context(|| format!("creating {}", path.display())),
    }
    let metadata =
        fs::symlink_metadata(path).with_context(|| format!("checking {}", path.display()))?;
    ensure!(
        metadata.is_dir() && !is_link(&metadata),
        "{} is not a regular directory",
        path.display()
    );
    Ok(())
}

fn regular_file_exists(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => {
            ensure!(
                metadata.is_file() && !is_link(&metadata),
                "{} is not a regular file",
                path.display()
            );
            Ok(true)
        }
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error).with_context(|| format!("checking {}", path.display())),
    }
}

fn is_link(metadata: &fs::Metadata) -> bool {
    if metadata.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    false
}

#[cfg(test)]
mod tests {
    use std::{
        cell::RefCell,
        collections::HashMap,
        io::{Cursor, Read},
    };

    use anyhow::bail;
    use ring::{
        digest::{digest, SHA256},
        rand::{SecureRandom, SystemRandom},
        signature::{Ed25519KeyPair, KeyPair},
    };

    use super::{UpdateProgress::*, *};
    use crate::manifest::{hex_encode, native_platform, sign_manifest, SCHEMA_VERSION};

    const EXE: &[u8] = b"native client";
    const NEXT_EXE: &[u8] = b"native client v2";
    const PACK: &[u8] = b"base pack";
    const EXTRA_PACK: &[u8] = b"extra";

    fn signing_key() -> Ed25519KeyPair {
        let pkcs8 = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).unwrap();
        Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap()
    }

    struct Fixture {
        dir: PathBuf,
        key: Ed25519KeyPair,
    }

    impl Fixture {
        fn new() -> Self {
            let key = signing_key();
            let mut nonce = [0; 16];
            SystemRandom::new().fill(&mut nonce).unwrap();
            let dir = std::env::temp_dir().join(format!(
                "rose-launcher-install-{:032x}",
                u128::from_be_bytes(nonce)
            ));
            fs::create_dir(&dir).unwrap();
            Self { dir, key }
        }

        fn root(&self) -> PathBuf {
            self.dir.join("install")
        }

        fn state(&self) -> PathBuf {
            self.root().join("installed.json")
        }

        fn open(&self, floor: u64) -> Result<Installation> {
            Installation::open(
                &self.root(),
                "stable",
                &native_platform(),
                floor,
                self.key.public_key().as_ref().try_into().unwrap(),
            )
        }

        fn source(&self, manifest: &Manifest, bytes: &[&'static [u8]]) -> MemorySource {
            MemorySource {
                envelope: sign_manifest(manifest, &self.key).unwrap(),
                blobs: bytes
                    .iter()
                    .map(|&bytes| (artifact(bytes).sha256, bytes))
                    .collect(),
                requested: RefCell::new(Vec::new()),
            }
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    struct MemorySource {
        envelope: Vec<u8>,
        blobs: HashMap<String, &'static [u8]>,
        requested: RefCell<Vec<String>>,
    }

    impl ReleaseSource for MemorySource {
        fn manifest(&self) -> Result<Vec<u8>> {
            Ok(self.envelope.clone())
        }

        fn artifact(&self, artifact: &Artifact) -> Result<Box<dyn Read>> {
            self.requested.borrow_mut().push(artifact.sha256.clone());
            let bytes = self
                .blobs
                .get(&artifact.sha256)
                .context("missing test artifact")?;
            Ok(Box::new(Cursor::new(*bytes)))
        }
    }

    fn artifact(bytes: &[u8]) -> Artifact {
        Artifact {
            sha256: hex_encode(digest(&SHA256, bytes).as_ref()),
            size: bytes.len() as u64,
        }
    }

    fn manifest(revision: u64, exe: &[u8], packs: &[&[u8]]) -> Manifest {
        Manifest {
            schema_version: SCHEMA_VERSION,
            channel: "stable".into(),
            platform: native_platform(),
            version: format!("1.0.{revision}"),
            revision,
            notes: None,
            executable: artifact(exe),
            packs: packs.iter().map(|bytes| artifact(bytes)).collect(),
        }
    }

    fn record_progress<'manifest, 'events>(
        expected: &'manifest Manifest,
        events: &'events RefCell<Vec<UpdateProgress<'manifest>>>,
    ) -> impl FnMut(UpdateProgress<'_>) + use<'manifest, 'events> {
        move |progress| {
            events.borrow_mut().push(match progress {
                Release(manifest) => {
                    assert_eq!(manifest, expected);
                    Release(expected)
                }
                CheckingCache => CheckingCache,
                Downloading { received, total } => Downloading { received, total },
                CheckingGame => CheckingGame,
            });
        }
    }

    fn reject_before_fetch(installation: &Installation, source: &MemorySource) {
        assert!(installation
            .update_with_progress(
                source,
                |_| panic!("unexpected preflight"),
                |progress| panic!("unexpected progress: {progress:?}"),
            )
            .is_err());
        assert!(source.requested.borrow().is_empty());
    }

    #[test]
    fn activates_exact_envelope_and_reuses_unchanged_artifacts() {
        let fixture = Fixture::new();
        let installation = fixture.open(1).unwrap();
        let mut first = fixture.source(&manifest(1, EXE, &[PACK]), &[EXE, PACK]);
        first.envelope.extend_from_slice(b"\n ");
        let first_release = installation
            .update(&first, |release| {
                assert!(installation.current().is_err());
                assert_eq!(fs::read(&release.executable)?, EXE);
                assert_eq!(fs::read(&release.packs[0])?, PACK);
                Ok(())
            })
            .unwrap();
        assert_eq!(fs::read(fixture.state()).unwrap(), first.envelope);
        assert_eq!(
            first_release
                .executable
                .file_name()
                .unwrap()
                .to_str()
                .unwrap(),
            format!("{}{EXE_SUFFIX}", artifact(EXE).sha256)
        );
        assert_eq!(
            first_release.packs[0]
                .file_name()
                .unwrap()
                .to_str()
                .unwrap(),
            format!("{}.rpak", artifact(PACK).sha256)
        );
        assert_ne!(
            first_release.executable.parent(),
            first_release.packs[0].parent()
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_ne!(
                fs::metadata(&first_release.executable)
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o111,
                0
            );
            assert_eq!(
                fs::metadata(&first_release.packs[0])
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o111,
                0
            );
        }

        let next = manifest(2, EXE, &[EXTRA_PACK, PACK]);
        let source = fixture.source(&next, &[EXTRA_PACK]);
        let release = installation.update(&source, |_| Ok(())).unwrap();
        assert_eq!(*source.requested.borrow(), [next.packs[0].sha256.clone()]);
        assert_eq!(release.executable, first_release.executable);
        assert_eq!(release.packs[1], first_release.packs[0]);
        assert_eq!(fs::read(&release.packs[0]).unwrap(), EXTRA_PACK);
        assert_eq!(fs::read(fixture.state()).unwrap(), source.envelope);

        let mut same = fixture.source(&next, &[]);
        same.envelope.extend_from_slice(b"\n ");
        let events = RefCell::new(Vec::new());
        installation
            .update_with_progress(
                &same,
                |_| panic!("already active"),
                record_progress(&next, &events),
            )
            .unwrap();
        assert_eq!(events.into_inner(), [Release(&next), CheckingCache]);
        assert!(same.requested.borrow().is_empty());
        assert_eq!(fs::read(fixture.state()).unwrap(), source.envelope);
        assert_eq!(installation.current().unwrap().manifest, next);
    }

    #[test]
    fn update_across_revisions_fetches_only_missing_patches_and_keeps_mount_order() {
        const PATCH_1: &[u8] = b"two changed dialogs";
        const PATCH_2: &[u8] = b"another changed dialog";

        let fixture = Fixture::new();
        let installation = fixture.open(1).unwrap();
        let first = fixture.source(&manifest(1, EXE, &[PACK]), &[EXE, PACK]);
        let original = installation.update(&first, |_| Ok(())).unwrap();

        let latest = manifest(3, EXE, &[PACK, PATCH_1, PATCH_2]);
        let source = fixture.source(&latest, &[PATCH_1, PATCH_2]);
        let events = RefCell::new(Vec::new());
        let updated = installation
            .update_with_progress(&source, |_| Ok(()), record_progress(&latest, &events))
            .unwrap();
        let first = latest.packs[1].size;
        let total = first + latest.packs[2].size;
        assert_eq!(
            events.into_inner(),
            [
                Release(&latest),
                CheckingCache,
                Downloading { received: 0, total },
                Downloading {
                    received: first,
                    total
                },
                Downloading {
                    received: total,
                    total
                },
                CheckingGame,
            ]
        );
        assert_eq!(
            *source.requested.borrow(),
            [artifact(PATCH_1).sha256, artifact(PATCH_2).sha256]
        );
        assert_eq!(updated.packs[0], original.packs[0]);
        assert_eq!(fs::read(&updated.packs[1]).unwrap(), PATCH_1);
        assert_eq!(fs::read(&updated.packs[2]).unwrap(), PATCH_2);

        let fresh = Fixture::new();
        let source = fresh.source(&latest, &[EXE, PACK, PATCH_1, PATCH_2]);
        fresh.open(1).unwrap().update(&source, |_| Ok(())).unwrap();
        assert_eq!(
            *source.requested.borrow(),
            [
                artifact(EXE).sha256,
                artifact(PACK).sha256,
                artifact(PATCH_1).sha256,
                artifact(PATCH_2).sha256
            ]
        );
    }

    #[test]
    fn failed_preflight_keeps_active_release_and_verified_downloads() {
        let fixture = Fixture::new();
        let installation = fixture.open(1).unwrap();
        let first = fixture.source(&manifest(1, EXE, &[PACK]), &[EXE, PACK]);
        let previous = installation.update(&first, |_| Ok(())).unwrap();

        let next = manifest(2, NEXT_EXE, &[EXTRA_PACK]);
        let source = fixture.source(&next, &[NEXT_EXE, EXTRA_PACK]);
        let events = RefCell::new(Vec::new());
        let result = installation.update_with_progress(
            &source,
            |release| {
                assert_eq!(events.borrow().last(), Some(&CheckingGame));
                assert_eq!(fs::read(&release.executable)?, NEXT_EXE);
                assert_eq!(fs::read(&release.packs[0])?, EXTRA_PACK);
                assert_eq!(installation.current()?.manifest.revision, 1);
                bail!("test preflight rejection")
            },
            record_progress(&next, &events),
        );
        assert_eq!(result.unwrap_err().to_string(), "release preflight failed");
        let total = next.executable.size + next.packs[0].size;
        assert_eq!(
            events.into_inner(),
            [
                Release(&next),
                CheckingCache,
                Downloading { received: 0, total },
                Downloading {
                    received: next.executable.size,
                    total
                },
                Downloading {
                    received: total,
                    total
                },
                CheckingGame,
            ]
        );
        drop(installation);

        let installation = fixture.open(1).unwrap();
        assert_eq!(fs::read(fixture.state()).unwrap(), first.envelope);
        assert_eq!(
            installation.current().unwrap().executable,
            previous.executable
        );
        let retry = fixture.source(&next, &[]);
        let events = RefCell::new(Vec::new());
        let release = installation
            .update_with_progress(&retry, |_| Ok(()), record_progress(&next, &events))
            .unwrap();
        assert_eq!(
            events.into_inner(),
            [Release(&next), CheckingCache, CheckingGame]
        );
        assert!(retry.requested.borrow().is_empty());
        assert_eq!(release.manifest, next);
        assert_eq!(fs::read(&previous.executable).unwrap(), EXE);
        assert_eq!(fs::read(&previous.packs[0]).unwrap(), PACK);
    }

    #[test]
    fn rejects_wrong_size_or_digest_without_activating() {
        let fixture = Fixture::new();
        let installation = fixture.open(1).unwrap();
        let first = fixture.source(&manifest(1, EXE, &[PACK]), &[EXE, PACK]);
        installation.update(&first, |_| Ok(())).unwrap();

        let next = manifest(2, NEXT_EXE, &[EXTRA_PACK]);
        for bad in [b"xxxx".as_slice(), b"xxxxx", b"extra-byte"] {
            let mut source = fixture.source(&next, &[NEXT_EXE]);
            source.blobs.insert(next.packs[0].sha256.clone(), bad);
            assert!(installation
                .update_with_progress(
                    &source,
                    |_| panic!("unexpected preflight"),
                    |progress| assert_ne!(progress, CheckingGame),
                )
                .is_err());
            assert!(source.requested.borrow().contains(&next.packs[0].sha256));
            assert_eq!(installation.current().unwrap().manifest.revision, 1);
        }
        // The verified executable survives the failed jobs, but no bad pack was committed.
        let retry = fixture.source(&next, &[EXTRA_PACK]);
        installation.update(&retry, |_| Ok(())).unwrap();
        assert_eq!(*retry.requested.borrow(), [next.packs[0].sha256.clone()]);
    }

    #[test]
    fn rejects_unauthenticated_or_off_scope_manifest_before_artifacts() {
        let fixture = Fixture::new();
        let installation = fixture.open(1).unwrap();
        let mut candidate = manifest(1, EXE, &[PACK]);
        let mut source = fixture.source(&candidate, &[]);
        source.envelope = sign_manifest(&candidate, &signing_key()).unwrap();
        reject_before_fetch(&installation, &source);
        source.envelope.truncate(1);
        reject_before_fetch(&installation, &source);

        candidate.channel = "preview".into();
        reject_before_fetch(&installation, &fixture.source(&candidate, &[]));
        candidate.channel = "stable".into();
        candidate.platform = if candidate.platform.starts_with("windows") {
            "linux-x86_64".into()
        } else {
            "windows-x86_64".into()
        };
        reject_before_fetch(&installation, &fixture.source(&candidate, &[]));
        assert!(installation.current().is_err());
    }

    #[test]
    fn enforces_revision_floor_and_rejects_downgrades_and_conflicts() {
        let fixture = Fixture::new();
        let installation = fixture.open(2).unwrap();
        let below_floor = fixture.source(&manifest(1, EXE, &[PACK]), &[]);
        reject_before_fetch(&installation, &below_floor);
        let active = fixture.source(&manifest(3, EXE, &[PACK]), &[EXE, PACK]);
        installation.update(&active, |_| Ok(())).unwrap();

        let mut replay = manifest(2, EXE, &[PACK]);
        replay.version = "9.0.0".into();
        reject_before_fetch(&installation, &fixture.source(&replay, &[]));
        replay.revision = 3;
        reject_before_fetch(&installation, &fixture.source(&replay, &[]));
        assert_eq!(installation.current().unwrap().manifest.revision, 3);
        drop(installation);

        let installation = fixture.open(4).unwrap();
        assert!(installation.current().is_err());
        let next = fixture.source(&manifest(4, EXE, &[PACK]), &[]);
        assert_eq!(
            installation
                .update(&next, |_| Ok(()))
                .unwrap()
                .manifest
                .revision,
            4
        );
        assert!(next.requested.borrow().is_empty());
    }

    #[test]
    fn corrupt_or_non_regular_cached_file_is_not_reused_or_overwritten() {
        let fixture = Fixture::new();
        let installation = fixture.open(1).unwrap();
        let first = fixture.source(&manifest(1, EXE, &[PACK]), &[EXE, PACK]);
        installation.update(&first, |_| Ok(())).unwrap();
        let active = fixture.source(&manifest(2, EXE, &[EXTRA_PACK]), &[EXTRA_PACK]);
        let release = installation.update(&active, |_| Ok(())).unwrap();
        let candidate = manifest(3, EXE, &[EXTRA_PACK]);
        let next = fixture.source(&candidate, &[EXTRA_PACK]);
        let reject_corrupt_cache = || {
            let events = RefCell::new(Vec::new());
            assert!(installation
                .update_with_progress(
                    &next,
                    |_| panic!("unexpected preflight"),
                    record_progress(&candidate, &events),
                )
                .is_err());
            assert_eq!(events.into_inner(), [Release(&candidate), CheckingCache]);
            assert!(next.requested.borrow().is_empty());
        };

        let corrupt = b"xxxxx";
        fs::write(&release.packs[0], corrupt).unwrap();
        assert!(installation.current().is_err());
        reject_corrupt_cache();
        assert_eq!(fs::read(&release.packs[0]).unwrap(), corrupt);

        fs::remove_file(&release.packs[0]).unwrap();
        fs::create_dir(&release.packs[0]).unwrap();
        assert!(installation.current().is_err());
        reject_corrupt_cache();
        assert_eq!(fs::read(fixture.state()).unwrap(), active.envelope);
    }

    #[test]
    fn invalid_installed_manifest_is_not_treated_as_missing() {
        let fixture = Fixture::new();
        let installation = fixture.open(1).unwrap();
        let first = manifest(1, EXE, &[PACK]);
        let source = fixture.source(&first, &[EXE, PACK]);
        installation.update(&source, |_| Ok(())).unwrap();
        let state = fixture.state();
        let bad_envelope = sign_manifest(&first, &signing_key()).unwrap();
        fs::write(&state, &bad_envelope).unwrap();
        assert!(installation.current().is_err());
        let next = fixture.source(&manifest(2, NEXT_EXE, &[PACK]), &[NEXT_EXE]);
        reject_before_fetch(&installation, &next);
        assert_eq!(fs::read(&state).unwrap(), bad_envelope);

        fs::remove_file(&state).unwrap();
        fs::create_dir(&state).unwrap();
        assert!(installation.current().is_err());
        reject_before_fetch(&installation, &next);
    }

    #[test]
    fn install_lock_is_exclusive_until_drop() {
        let fixture = Fixture::new();
        let installation = fixture.open(1).unwrap();
        assert!(fixture.open(1).is_err());
        drop(installation);
        assert!(fixture.open(1).is_ok());
    }

    #[test]
    fn rejects_a_second_update_on_the_same_handle_during_preflight() {
        let fixture = Fixture::new();
        let installation = fixture.open(1).unwrap();
        let source = fixture.source(&manifest(1, EXE, &[PACK]), &[EXE, PACK]);
        let nested = fixture.source(&manifest(2, NEXT_EXE, &[PACK]), &[NEXT_EXE]);
        installation
            .update(&source, |_| {
                reject_before_fetch(&installation, &nested);
                Ok(())
            })
            .unwrap();
        assert_eq!(installation.current().unwrap().manifest.revision, 1);
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlink_root_and_cache() {
        use std::os::unix::fs::symlink;

        let fixture = Fixture::new();
        let outside = fixture.dir.join("outside");
        fs::create_dir(&outside).unwrap();
        symlink(&outside, fixture.root()).unwrap();
        assert!(fixture.open(1).is_err());
        fs::remove_file(fixture.root()).unwrap();

        fs::create_dir(fixture.root()).unwrap();
        symlink(&outside, fixture.root().join("cache")).unwrap();
        assert!(fixture.open(1).is_err());
        assert!(outside.read_dir().unwrap().next().is_none());
    }
}
