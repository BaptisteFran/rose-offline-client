//! A full pack stores a magic/version, 32-byte salt, u64 index offset, and u32
//! encrypted index length. All integers are little-endian. The header is the
//! index's AAD. Contiguous encrypted assets follow the header, then the index.
//! The decrypted index is a u32 count followed by sorted records of u16 path
//! length, u32 plaintext asset length, and the canonical UTF-8 path. Record
//! order determines each asset's offset and nonce; its path is its AAD.
//!
//! A patch pack uses its own magic and adds a 32-byte base ID to the end of
//! the header: SHA-256 of the preceding pack salts in mount order. Its index
//! can use a length of `u32::MAX` for a deleted path, with no asset data.

use std::{
    collections::{HashMap, HashSet},
    fs::{self, File, OpenOptions},
    io::{ErrorKind, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::Mutex,
};

use anyhow::{anyhow, ensure, Context, Result};
use ring::{
    aead, digest, hkdf,
    rand::{SecureRandom, SystemRandom},
};
use rose_file_readers::{VfsError, VfsFile, VfsPath, VirtualFilesystemDevice};

const MAGIC: [u8; 8] = *b"ROSEPAK\x01";
const PATCH_MAGIC: [u8; 8] = *b"ROSEPAT\x01";
const SALT_LEN: usize = 32;
const OFFSET_FIELD: usize = MAGIC.len() + SALT_LEN;
const LENGTH_FIELD: usize = OFFSET_FIELD + 8;
const HEADER_LEN: usize = LENGTH_FIELD + 4;
const PATCH_HEADER_LEN: usize = HEADER_LEN + 32;
const DELETED: u32 = u32::MAX;
const TAG_LEN: usize = aead::MAX_TAG_LEN;
const COUNT_LEN: usize = 4;
const RECORD_PREFIX_LEN: usize = 2 + 4;

const MAX_INDEX_BYTES: usize = 32 * 1024 * 1024;
const MAX_ENTRIES: usize = 250_000;
const MAX_PATH_BYTES: usize = 1024;
const MAX_ASSET_BYTES: usize = 256 * 1024 * 1024;

pub type AssetPackKey = [u8; 32];

pub const SHARED_CATALOGS_PREFIX: &str = "ROSEPORTAL/CATALOGS/SHARED";
pub const CLIENT_CATALOGS_PREFIX: &str = "ROSEPORTAL/CATALOGS/CLIENT";
pub const ITEM_ICON_SHEETS_PREFIX: &str = "ROSEPORTAL/ICONS";
pub const NATIVE_PREFIX: &str = "ROSEPORTAL/NATIVE";

/// Reads an exact 32-byte raw key file.
pub fn read_key(path: &Path) -> Result<AssetPackKey> {
    let (mut file, len) = open_regular_file(path).context("opening asset-pack key")?;
    ensure!(len == 32, "asset-pack key must contain exactly 32 bytes");
    let key = read_array(&mut file).context("reading asset-pack key")?;
    ensure!(
        file.read(&mut [0]).context("reading asset-pack key")? == 0,
        "asset-pack key must contain exactly 32 bytes"
    );
    Ok(key)
}

/// Creates a new raw key without replacing an existing file.
pub fn generate_key(path: &Path) -> Result<()> {
    let key: AssetPackKey = random_bytes()?;
    write_new_file(path, true, |file| Ok(file.write_all(&key)?)).context("creating asset-pack key")
}

struct Entry {
    path: String,
    offset: u64,
    encrypted_len: Option<usize>,
}

/// An authenticated, read-only virtual filesystem with on-demand asset decryption.
pub struct EncryptedAssetPack {
    file: Mutex<File>,
    key: aead::LessSafeKey,
    entries: Vec<Entry>,
    salt: [u8; SALT_LEN],
    base_id: Option<[u8; 32]>,
}

impl EncryptedAssetPack {
    /// Authenticates and validates the index. Asset bytes are checked when read.
    pub fn open(path: &Path, key: &AssetPackKey) -> Result<Self> {
        let (mut file, file_len) = open_regular_file(path).context("opening asset pack")?;
        let base_header: [u8; HEADER_LEN] =
            read_array(&mut file).context("reading asset-pack header")?;
        let base_id = if base_header.starts_with(&PATCH_MAGIC) {
            Some(read_array::<32>(&mut file).context("reading asset patch base ID")?)
        } else {
            ensure!(
                base_header.starts_with(&MAGIC),
                "unsupported asset-pack format or version"
            );
            None
        };
        let mut header = [0; PATCH_HEADER_LEN];
        header[..HEADER_LEN].copy_from_slice(&base_header);
        let header = if let Some(id) = &base_id {
            header[HEADER_LEN..].copy_from_slice(id);
            &header[..]
        } else {
            &header[..HEADER_LEN]
        };
        let mut fields = &base_header[OFFSET_FIELD..];
        let index_offset = u64::from_le_bytes(read_array(&mut fields)?);
        let index_len = u32::from_le_bytes(read_array(&mut fields)?) as usize;
        ensure!(
            (COUNT_LEN + TAG_LEN..=MAX_INDEX_BYTES + TAG_LEN).contains(&index_len),
            "invalid asset-pack index length"
        );
        ensure!(
            index_offset >= header.len() as u64
                && index_offset.checked_add(index_len as u64) == Some(file_len),
            "invalid asset-pack index offset or file length"
        );

        let salt = read_array(&mut &base_header[MAGIC.len()..OFFSET_FIELD])?;
        let key = derive_pack_key(key, &salt)?;
        let mut index = allocate_buffer(index_len)?;
        file.seek(SeekFrom::Start(index_offset))?;
        file.read_exact(&mut index)
            .context("reading encrypted asset-pack index")?;
        let index = key
            .open_in_place(nonce(0), aead::Aad::from(header), &mut index)
            .map_err(|_| anyhow!("asset-pack index authentication failed"))?;
        let entries = parse_index(index, index_offset, base_id.is_some())
            .context("validating asset-pack index")?;
        Ok(Self {
            file: Mutex::new(file),
            key,
            entries,
            salt,
            base_id,
        })
    }

    /// Iterates over normalized paths in the authenticated index, including patch deletions.
    pub fn paths(&self) -> impl ExactSizeIterator<Item = &str> + '_ {
        self.entries.iter().map(|entry| entry.path.as_str())
    }

    /// Authenticates every entry without extracting or retaining the asset bytes.
    pub fn verify_all(&self) -> Result<usize> {
        let mut count = 0;
        for (i, entry) in self.entries.iter().enumerate() {
            if entry.encrypted_len.is_some() {
                self.read_entry(i)
                    .with_context(|| format!("verifying {}", entry.path))?;
                count += 1;
            }
        }
        Ok(count)
    }

    fn find(&self, path: &VfsPath<'_>) -> Option<usize> {
        let name = path.path().to_str()?;
        self.entries
            .binary_search_by(|entry| entry.path.as_str().cmp(name))
            .ok()
            .filter(|&i| self.entries[i].encrypted_len.is_some())
    }

    fn read_entry(&self, i: usize) -> Result<Vec<u8>> {
        let entry = &self.entries[i];
        let mut buffer = allocate_buffer(entry.encrypted_len.context("asset was deleted")?)?;
        {
            let mut file = self
                .file
                .lock()
                .map_err(|_| anyhow!("asset-pack file lock poisoned"))?;
            file.seek(SeekFrom::Start(entry.offset))?;
            file.read_exact(&mut buffer)
                .context("reading encrypted asset-pack entry")?;
        }
        let len = self
            .key
            .open_in_place(
                entry_nonce(i),
                aead::Aad::from(entry.path.as_bytes()),
                &mut buffer,
            )
            .map_err(|_| anyhow!("asset-pack entry authentication failed"))?
            .len();
        buffer.truncate(len);
        Ok(buffer)
    }
}

impl VirtualFilesystemDevice for EncryptedAssetPack {
    fn open_file(&self, path: &VfsPath<'_>) -> Result<VfsFile<'_>> {
        let i = self
            .find(path)
            .ok_or_else(|| VfsError::FileNotFound(path.path().into()))?;
        Ok(VfsFile::Buffer(self.read_entry(i)?))
    }

    fn exists(&self, path: &VfsPath<'_>) -> bool {
        self.find(path).is_some()
    }
}

/// A mounted asset snapshot: disjoint full packs followed by an ordered chain of patches.
pub struct AssetPackSet {
    packs: Vec<EncryptedAssetPack>,
    assets: HashMap<String, (usize, usize)>,
    snapshot_id: [u8; 32],
}

impl AssetPackSet {
    pub fn open<'a>(paths: impl IntoIterator<Item = &'a Path>, key: &AssetPackKey) -> Result<Self> {
        let mut paths_seen: Vec<&Path> = Vec::new();
        let mut packs = Vec::new();
        let mut assets: HashMap<String, (usize, usize)> = HashMap::new();
        let mut chain = digest::Context::new(&digest::SHA256);
        let mut patched = false;
        for path in paths {
            let pack = EncryptedAssetPack::open(path, key)
                .with_context(|| format!("Mounting asset pack {}", path.display()))?;
            if let Some(base_id) = &pack.base_id {
                ensure!(!packs.is_empty(), "asset patch needs a full base pack");
                ensure!(
                    chain.clone().finish().as_ref() == base_id,
                    "asset patch {} does not match the preceding pack stack",
                    path.display()
                );
                patched = true;
            } else {
                ensure!(!patched, "full asset packs must precede patches");
            }
            for (i, entry) in pack.entries.iter().enumerate() {
                if entry.encrypted_len.is_none() {
                    assets.remove(&entry.path);
                    continue;
                }
                if !patched {
                    if let Some(&(first, _)) = assets.get(&entry.path) {
                        anyhow::bail!(
                            "Duplicate asset-pack path {} in {} and {}",
                            entry.path,
                            paths_seen[first].display(),
                            path.display()
                        );
                    }
                }
                assets.insert(entry.path.clone(), (packs.len(), i));
            }
            chain.update(&pack.salt);
            paths_seen.push(path);
            packs.push(pack);
        }
        ensure!(!packs.is_empty(), "At least one asset pack is required");
        let mut snapshot_id = [0; 32];
        snapshot_id.copy_from_slice(chain.finish().as_ref());
        Ok(Self {
            packs,
            assets,
            snapshot_id,
        })
    }
}

impl VirtualFilesystemDevice for AssetPackSet {
    fn open_file(&self, path: &VfsPath<'_>) -> Result<VfsFile<'_>> {
        let (pack, entry) = path
            .path()
            .to_str()
            .and_then(|name| self.assets.get(name))
            .copied()
            .ok_or_else(|| VfsError::FileNotFound(path.path().into()))?;
        Ok(VfsFile::Buffer(self.packs[pack].read_entry(entry)?))
    }

    fn exists(&self, path: &VfsPath<'_>) -> bool {
        path.path()
            .to_str()
            .is_some_and(|name| self.assets.contains_key(name))
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct PatchStats {
    pub added: usize,
    pub modified: usize,
    pub removed: usize,
}

impl PatchStats {
    pub fn is_empty(&self) -> bool {
        self.added == 0 && self.modified == 0 && self.removed == 0
    }
}

/// Creates a new pack from `(relative VFS path, source file)` pairs.
/// Paths must use `/` and are stored with the VFS's case normalization.
pub fn create_pack(
    output: &Path,
    key: &AssetPackKey,
    inputs: Vec<(String, PathBuf)>,
) -> Result<()> {
    let entries = normalize_inputs(inputs)?
        .into_iter()
        .map(|(name, source)| (name, Some(source)))
        .collect();
    write_pack(output, key, entries, None)
}

/// Diffs the complete current set of inputs against a prior snapshot.
/// A no-op produces no file. Paths absent from the current snapshot are deleted.
pub fn create_patch(
    output: &Path,
    key: &AssetPackKey,
    base: &AssetPackSet,
    inputs: Vec<(String, PathBuf)>,
) -> Result<PatchStats> {
    match output.symlink_metadata() {
        Ok(_) => anyhow::bail!("refusing to overwrite {}", output.display()),
        Err(error) if error.kind() == ErrorKind::NotFound => (),
        Err(error) => return Err(error).context("checking asset patch output"),
    }
    let mut stats = PatchStats::default();
    let mut entries = Vec::new();
    let mut remaining = base
        .assets
        .keys()
        .map(String::as_str)
        .collect::<HashSet<_>>();
    for (name, source) in normalize_inputs(inputs)? {
        remaining.remove(name.as_str());
        if let Some(&(pack, entry)) = base.assets.get(&name) {
            let current = read_asset(&source)
                .with_context(|| format!("reading asset source {}", source.display()))?;
            let pack = &base.packs[pack];
            if pack.entries[entry].encrypted_len == Some(current.len() + TAG_LEN)
                && pack
                    .read_entry(entry)
                    .with_context(|| format!("reading base asset {name}"))?
                    == current
            {
                continue;
            }
            stats.modified += 1;
        } else {
            stats.added += 1;
        }
        entries.push((name, Some(source)));
    }
    stats.removed = remaining.len();
    entries.extend(remaining.into_iter().map(|name| (name.to_owned(), None)));
    if !stats.is_empty() {
        entries.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        write_pack(output, key, entries, Some(base.snapshot_id))?;
    }
    Ok(stats)
}

fn normalize_inputs(mut inputs: Vec<(String, PathBuf)>) -> Result<Vec<(String, PathBuf)>> {
    ensure!(inputs.len() <= MAX_ENTRIES, "too many asset-pack entries");
    for (name, source) in &mut inputs {
        *name = canonical_path(name).with_context(|| {
            format!(
                "invalid asset-pack input path {name:?} from {}",
                source.display()
            )
        })?;
    }
    inputs.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    ensure!(
        !inputs.windows(2).any(|pair| pair[0].0 == pair[1].0),
        "duplicate asset-pack path"
    );
    Ok(inputs)
}

fn write_pack(
    output: &Path,
    key: &AssetPackKey,
    entries: Vec<(String, Option<PathBuf>)>,
    base_id: Option<[u8; 32]>,
) -> Result<()> {
    ensure!(entries.len() <= MAX_ENTRIES, "too many asset-pack entries");
    let index_len = COUNT_LEN
        + entries
            .iter()
            .map(|(name, _)| RECORD_PREFIX_LEN + name.len())
            .sum::<usize>();
    ensure!(
        index_len <= MAX_INDEX_BYTES,
        "asset-pack index is too large"
    );

    let salt = random_bytes::<SALT_LEN>()?;
    let key = derive_pack_key(key, &salt)?;
    let mut header = [0; PATCH_HEADER_LEN];
    let header = if let Some(id) = base_id {
        header[..MAGIC.len()].copy_from_slice(&PATCH_MAGIC);
        header[HEADER_LEN..].copy_from_slice(&id);
        &mut header[..]
    } else {
        header[..MAGIC.len()].copy_from_slice(&MAGIC);
        &mut header[..HEADER_LEN]
    };
    header[MAGIC.len()..OFFSET_FIELD].copy_from_slice(&salt);
    write_new_file(output, false, |file| {
        let mut index = Vec::new();
        index
            .try_reserve_exact(index_len)
            .context("allocating asset-pack index")?;
        index.extend_from_slice(&(entries.len() as u32).to_le_bytes());

        // The header can only be authenticated once we know where the index landed.
        file.seek(SeekFrom::Start(header.len() as u64))?;
        for (i, (name, source)) in entries.into_iter().enumerate() {
            let len = if let Some(source) = source {
                let mut data = read_asset(&source)
                    .with_context(|| format!("reading asset source {}", source.display()))?;
                seal_and_write(file, &key, entry_nonce(i), name.as_bytes(), &mut data)
                    .context("writing encrypted asset-pack entry")?;
                data.len() as u32
            } else {
                DELETED
            };
            index.extend_from_slice(&(name.len() as u16).to_le_bytes());
            index.extend_from_slice(&len.to_le_bytes());
            index.extend_from_slice(name.as_bytes());
        }

        header[OFFSET_FIELD..LENGTH_FIELD].copy_from_slice(&file.stream_position()?.to_le_bytes());
        header[LENGTH_FIELD..LENGTH_FIELD + 4]
            .copy_from_slice(&((index.len() + TAG_LEN) as u32).to_le_bytes());
        seal_and_write(file, &key, nonce(0), header, &mut index)
            .context("writing encrypted asset-pack index")?;
        file.seek(SeekFrom::Start(0))?;
        file.write_all(header).context("writing asset-pack header")
    })
    .context("creating asset pack")
}

fn parse_index(mut index: &[u8], index_offset: u64, is_patch: bool) -> Result<Vec<Entry>> {
    let count = u32::from_le_bytes(read_array(&mut index)?) as usize;
    ensure!(
        count <= MAX_ENTRIES && count <= index.len() / (RECORD_PREFIX_LEN + 1),
        "invalid asset-pack entry count"
    );
    let mut entries: Vec<Entry> = Vec::new();
    entries
        .try_reserve_exact(count)
        .context("allocating asset-pack entries")?;
    let mut offset = if is_patch {
        PATCH_HEADER_LEN
    } else {
        HEADER_LEN
    } as u64;
    for _ in 0..count {
        let path_len = u16::from_le_bytes(read_array(&mut index)?) as usize;
        let length = u32::from_le_bytes(read_array(&mut index)?);
        let encrypted_len = if is_patch && length == DELETED {
            None
        } else {
            let asset_len = length as usize;
            ensure!(
                asset_len <= MAX_ASSET_BYTES,
                "asset-pack entry is too large"
            );
            Some(asset_len + TAG_LEN)
        };
        ensure!(
            (1..=MAX_PATH_BYTES).contains(&path_len),
            "invalid asset-pack path length"
        );
        let path = index.get(..path_len).context("truncated asset-pack path")?;
        index = &index[path_len..];
        let path = std::str::from_utf8(path).context("invalid asset-pack path encoding")?;
        ensure!(
            canonical_path(path)? == path,
            "noncanonical asset-pack path"
        );
        if let Some(previous) = entries.last() {
            ensure!(
                previous.path.as_str() < path,
                "duplicate or unsorted asset-pack path"
            );
        }

        let end = offset
            .checked_add(encrypted_len.unwrap_or(0) as u64)
            .filter(|&end| end <= index_offset)
            .context("asset-pack entry extends past the data region")?;
        entries.push(Entry {
            path: path.into(),
            offset,
            encrypted_len,
        });
        offset = end;
    }
    ensure!(
        index.is_empty() && offset == index_offset,
        "unexpected asset-pack data"
    );
    Ok(entries)
}

fn canonical_path(path: &str) -> Result<String> {
    ensure!(
        path.len() <= MAX_PATH_BYTES
            && path.trim() == path
            && !path
                .chars()
                // Some legacy filenames use Latin-1 C1 code points as literal path bytes.
                .any(|c| matches!(c, '\\' | ':') || c.is_ascii_control())
            && path.split('/').all(|c| !matches!(c, "" | "." | "..")),
        "invalid relative asset-pack path"
    );
    let normalized = VfsPath::normalise_path(path)
        .into_os_string()
        .into_string()
        .map_err(|_| anyhow!("invalid normalized asset-pack path encoding"))?;
    ensure!(
        normalized.len() <= MAX_PATH_BYTES,
        "normalized asset-pack path is too long"
    );
    Ok(normalized)
}

fn derive_pack_key(key: &AssetPackKey, salt: &[u8]) -> Result<aead::LessSafeKey> {
    let prk = hkdf::Salt::new(hkdf::HKDF_SHA256, salt).extract(key);
    let info: &[&[u8]] = &[b"rose-asset-pack/v1/chacha20-poly1305"];
    let okm = prk
        .expand(info, &aead::CHACHA20_POLY1305)
        .map_err(|_| anyhow!("asset-pack key derivation failed"))?;
    Ok(aead::LessSafeKey::new(aead::UnboundKey::from(okm)))
}

fn nonce(counter: u64) -> aead::Nonce {
    let mut bytes = [0; aead::NONCE_LEN];
    bytes[4..].copy_from_slice(&counter.to_le_bytes());
    aead::Nonce::assume_unique_for_key(bytes)
}

fn entry_nonce(i: usize) -> aead::Nonce {
    // Counter zero is reserved for the index, under a fresh per-pack key.
    nonce(i as u64 + 1)
}

fn seal_and_write(
    file: &mut File,
    key: &aead::LessSafeKey,
    nonce: aead::Nonce,
    aad: &[u8],
    buffer: &mut [u8],
) -> Result<()> {
    let tag = key
        .seal_in_place_separate_tag(nonce, aead::Aad::from(aad), buffer)
        .map_err(|_| anyhow!("asset-pack encryption failed"))?;
    file.write_all(buffer)?;
    Ok(file.write_all(tag.as_ref())?)
}

fn open_regular_file(path: &Path) -> Result<(File, u64)> {
    let file = File::open(path)?;
    let metadata = file.metadata()?;
    ensure!(metadata.is_file(), "not a regular file");
    Ok((file, metadata.len()))
}

fn read_asset(path: &Path) -> Result<Vec<u8>> {
    let (mut file, len) = open_regular_file(path)?;
    ensure!(
        len <= MAX_ASSET_BYTES as u64,
        "asset exceeds {MAX_ASSET_BYTES} bytes"
    );
    let mut buffer = allocate_buffer(len as usize)?;
    file.read_exact(&mut buffer)?;
    ensure!(file.read(&mut [0])? == 0, "asset grew while being read");
    Ok(buffer)
}

fn allocate_buffer(len: usize) -> Result<Vec<u8>> {
    let mut buffer = Vec::new();
    buffer
        .try_reserve_exact(len)
        .context("allocating asset-pack buffer")?;
    buffer.resize(len, 0);
    Ok(buffer)
}

fn read_array<const N: usize>(reader: &mut impl Read) -> Result<[u8; N]> {
    let mut bytes = [0; N];
    reader.read_exact(&mut bytes)?;
    Ok(bytes)
}

fn random_bytes<const N: usize>() -> Result<[u8; N]> {
    let mut bytes = [0; N];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| anyhow!("asset-pack random generation failed"))?;
    Ok(bytes)
}

fn write_new_file(
    path: &Path,
    private: bool,
    write: impl FnOnce(&mut File) -> Result<()>,
) -> Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    if private {
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
    }
    let mut file = options.open(path)?;
    let result = write(&mut file).and_then(|()| file.sync_all().context("syncing new file"));
    drop(file);
    // Only attempt cleanup after our exclusive create succeeded.
    if let Err(error) = result {
        match fs::remove_file(path) {
            Err(cleanup) if cleanup.kind() != ErrorKind::NotFound => {
                return Err(error.context(format!("failed to remove incomplete file: {cleanup}")));
            }
            _ => return Err(error),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rose_file_readers::VirtualFilesystem;

    const TEST_KEY: AssetPackKey = [7; 32];

    struct TestDir(PathBuf);

    impl TestDir {
        fn new() -> Self {
            let id = u128::from_le_bytes(random_bytes().unwrap());
            let path = std::env::temp_dir().join(format!("rose-asset-pack-{id:032x}"));
            fs::create_dir(&path).unwrap();
            Self(path)
        }

        fn write(&self, name: &str, data: &[u8]) -> PathBuf {
            let path = self.0.join(name);
            fs::write(&path, data).unwrap();
            path
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn path_validation_preserves_legacy_c1_code_points() {
        assert_eq!(
            canonical_path("3ddata/legacy_\u{82}.dds").unwrap(),
            "3DDATA/LEGACY_\u{82}.DDS",
        );
        assert!(canonical_path("3ddata/bad_\u{1f}.dds").is_err());
    }

    #[test]
    fn vfs_round_trip_uses_normalized_paths_and_random_access() {
        let dir = TestDir::new();
        let pack = dir.0.join("assets.pack");
        create_pack(
            &pack,
            &TEST_KEY,
            vec![
                ("Mixed/Empty".into(), dir.write("empty", b"")),
                (
                    "3ddata/Textures/Straße.dds".into(),
                    dir.write("texture", b"asset content"),
                ),
            ],
        )
        .unwrap();
        let pack = EncryptedAssetPack::open(&pack, &TEST_KEY).unwrap();
        assert_eq!(
            pack.paths().collect::<Vec<_>>(),
            ["3DDATA/TEXTURES/STRASSE.DDS", "MIXED/EMPTY"]
        );
        let vfs = VirtualFilesystem::new(vec![Box::new(pack)]);
        for (name, expected) in [
            ("mixed/empty", &b""[..]),
            (r"  3DDATA\textures\strasse.DDS  ", &b"asset content"[..]),
            ("MIXED/EMPTY", &b""[..]),
        ] {
            assert!(vfs.exists(name));
            match vfs.open_file(name).unwrap() {
                VfsFile::Buffer(data) => assert_eq!(data, expected),
                VfsFile::View(_) => panic!("expected an owned asset buffer"),
            }
        }
        assert!(!vfs.exists("missing"));
        let error = vfs.open_file("missing").err().unwrap();
        assert!(matches!(
            error.downcast_ref::<VfsError>(),
            Some(VfsError::FileNotFound(_))
        ));
    }

    #[test]
    fn two_dialog_edits_create_a_small_patch_and_leave_the_rest_in_the_base() {
        let dir = TestDir::new();
        let base_path = dir.0.join("game.rpak");
        let patch_path = dir.0.join("dialogs.rpak");
        let mut inputs = vec![
            (
                "3DDATA/MAPS/MAP.ZON".into(),
                dir.write("map", &vec![7; 4 * 1024 * 1024]),
            ),
            ("ui/first.xml".into(), dir.write("first-old", b"old one")),
            ("ui/second.xml".into(), dir.write("second-old", b"old two")),
        ];
        create_pack(&base_path, &TEST_KEY, inputs.clone()).unwrap();
        inputs[1].1 = dir.write("first-new", b"new one");
        inputs[2] = ("UI/SECOND.XML".into(), dir.write("second-new", b"new two"));
        let base = AssetPackSet::open([base_path.as_path()], &TEST_KEY).unwrap();
        let stats = create_patch(&patch_path, &TEST_KEY, &base, inputs).unwrap();
        assert_eq!(
            stats,
            PatchStats {
                added: 0,
                modified: 2,
                removed: 0
            }
        );
        let patch = EncryptedAssetPack::open(&patch_path, &TEST_KEY).unwrap();
        assert_eq!(
            patch.paths().collect::<Vec<_>>(),
            ["UI/FIRST.XML", "UI/SECOND.XML"]
        );
        assert_eq!(patch.verify_all().unwrap(), 2);
        assert!(fs::metadata(&patch_path).unwrap().len() < 1024);
        assert!(fs::metadata(&base_path).unwrap().len() > 4 * 1024 * 1024);

        let snapshot = AssetPackSet::open([base_path.as_path(), &patch_path], &TEST_KEY).unwrap();
        let vfs = VirtualFilesystem::new(vec![Box::new(snapshot)]);
        assert!(vfs.exists("3ddata/maps/map.zon"));
        for (path, expected) in [("ui/first.xml", b"new one"), ("ui/second.xml", b"new two")] {
            assert!(
                matches!(vfs.open_file(path).unwrap(), VfsFile::Buffer(data) if data.as_slice() == expected)
            );
        }
        assert!(
            matches!(base.open_file(&VfsPath::from("ui/first.xml")).unwrap(), VfsFile::Buffer(data) if data == b"old one")
        );
    }

    #[test]
    fn patches_can_delete_add_and_restore_paths_and_diff_against_the_current_snapshot() {
        let dir = TestDir::new();
        let base_path = dir.0.join("base.rpak");
        let extra_path = dir.0.join("extra.rpak");
        let patch1 = dir.0.join("patch1.rpak");
        let patch2 = dir.0.join("patch2.rpak");
        let noop = dir.0.join("noop.rpak");
        let old = dir.write("original", b"dialog");
        let extra = dir.write("extra", b"extra");
        let empty = dir.write("empty", b"");
        create_pack(
            &base_path,
            &TEST_KEY,
            vec![("ui/old.xml".into(), old.clone())],
        )
        .unwrap();
        create_pack(
            &extra_path,
            &TEST_KEY,
            vec![("extra".into(), extra.clone())],
        )
        .unwrap();
        let base = AssetPackSet::open([base_path.as_path(), &extra_path], &TEST_KEY).unwrap();
        let inputs = vec![
            ("ui/empty.xml".into(), empty),
            ("extra".into(), extra.clone()),
        ];
        let stats = create_patch(&patch1, &TEST_KEY, &base, inputs.clone()).unwrap();
        assert_eq!(
            stats,
            PatchStats {
                added: 1,
                modified: 0,
                removed: 1
            }
        );
        let stack1 = [base_path.as_path(), &extra_path, &patch1];
        let first = AssetPackSet::open(stack1, &TEST_KEY).unwrap();
        assert!(!first.exists(&VfsPath::from("ui/old.xml")));
        assert!(first.open_file(&VfsPath::from("ui/old.xml")).is_err());
        assert!(
            matches!(first.open_file(&VfsPath::from("ui/empty.xml")).unwrap(), VfsFile::Buffer(data) if data.is_empty())
        );
        assert!(create_patch(&noop, &TEST_KEY, &first, inputs.clone())
            .unwrap()
            .is_empty());
        assert!(!noop.exists());
        assert!(create_patch(&patch1, &TEST_KEY, &first, inputs).is_err());

        let restored = vec![("UI/OLD.XML".into(), old), ("extra".into(), extra)];
        let stats = create_patch(&patch2, &TEST_KEY, &first, restored).unwrap();
        assert_eq!(
            stats,
            PatchStats {
                added: 1,
                modified: 0,
                removed: 1
            }
        );
        let second =
            AssetPackSet::open(stack1.into_iter().chain([patch2.as_path()]), &TEST_KEY).unwrap();
        assert!(second.exists(&VfsPath::from("ui/old.xml")));
        assert!(!second.exists(&VfsPath::from("ui/empty.xml")));

        assert!(AssetPackSet::open([patch1.as_path()], &TEST_KEY).is_err());
        assert!(
            AssetPackSet::open([extra_path.as_path(), &base_path, &patch1], &TEST_KEY).is_err()
        );
        assert!(
            AssetPackSet::open([base_path.as_path(), &extra_path, &patch2], &TEST_KEY).is_err()
        );
        assert!(
            AssetPackSet::open(stack1.into_iter().chain([base_path.as_path()]), &TEST_KEY).is_err()
        );
        let mut tampered = fs::read(&patch2).unwrap();
        tampered[HEADER_LEN] ^= 1;
        let bad = dir.write("tampered.rpak", &tampered);
        assert!(EncryptedAssetPack::open(&bad, &TEST_KEY).is_err());
    }

    #[test]
    fn rejects_wrong_key_and_tampered_index_or_asset() {
        let dir = TestDir::new();
        let path = dir.0.join("assets.pack");
        create_pack(
            &path,
            &TEST_KEY,
            vec![("item".into(), dir.write("source", b"payload"))],
        )
        .unwrap();
        assert!(EncryptedAssetPack::open(&path, &[8; 32]).is_err());

        let mut bytes = fs::read(&path).unwrap();
        bytes[HEADER_LEN] ^= 1;
        fs::write(&path, &bytes).unwrap();
        let pack = EncryptedAssetPack::open(&path, &TEST_KEY).unwrap();
        let error = pack.open_file(&VfsPath::from("item")).err().unwrap();
        assert!(error.downcast_ref::<VfsError>().is_none());
        assert!(error.to_string().contains("authentication failed"));
        drop(pack);

        *bytes.last_mut().unwrap() ^= 1;
        fs::write(&path, bytes).unwrap();
        assert!(EncryptedAssetPack::open(&path, &TEST_KEY).is_err());
    }

    #[test]
    fn same_master_key_cannot_authenticate_entries_swapped_between_packs() {
        let dir = TestDir::new();
        let first = dir.0.join("first.pack");
        let second = dir.0.join("second.pack");
        let inputs = vec![("item".into(), dir.write("source", b"payload"))];
        create_pack(&first, &TEST_KEY, inputs.clone()).unwrap();
        create_pack(&second, &TEST_KEY, inputs).unwrap();
        let mut first_bytes = fs::read(&first).unwrap();
        let second_bytes = fs::read(&second).unwrap();
        assert_ne!(
            first_bytes[MAGIC.len()..OFFSET_FIELD],
            second_bytes[MAGIC.len()..OFFSET_FIELD]
        );
        let range = HEADER_LEN..HEADER_LEN + b"payload".len() + TAG_LEN;
        first_bytes[range.clone()].copy_from_slice(&second_bytes[range]);
        fs::write(&first, first_bytes).unwrap();
        let pack = EncryptedAssetPack::open(&first, &TEST_KEY).unwrap();
        assert!(pack.open_file(&VfsPath::from("item")).is_err());
    }

    #[test]
    fn rejects_duplicate_and_invalid_asset_paths() {
        let dir = TestDir::new();
        let pack = dir.0.join("assets.pack");
        let source = dir.write("source", b"asset");
        for name in [
            "",
            "/item",
            "dir//item",
            "dir/../item",
            "dir/./item",
            r"dir\item",
            "C:item",
            "dir/item/",
            "nul\0byte",
        ] {
            assert!(
                create_pack(&pack, &TEST_KEY, vec![(name.into(), source.clone())]).is_err(),
                "accepted {name:?}"
            );
            assert!(!pack.exists());
        }
        let duplicates = vec![
            ("Items/Item".into(), source.clone()),
            ("items/item".into(), source),
        ];
        assert!(create_pack(&pack, &TEST_KEY, duplicates).is_err());
        assert!(!pack.exists());
    }

    #[test]
    fn rejects_truncated_or_extended_pack() {
        let dir = TestDir::new();
        let path = dir.0.join("assets.pack");
        create_pack(&path, &TEST_KEY, vec![]).unwrap();
        let mut bytes = fs::read(&path).unwrap();
        fs::write(&path, &bytes[..bytes.len() - 1]).unwrap();
        assert!(EncryptedAssetPack::open(&path, &TEST_KEY).is_err());
        bytes.push(0);
        fs::write(&path, bytes).unwrap();
        assert!(EncryptedAssetPack::open(&path, &TEST_KEY).is_err());
    }

    #[test]
    fn index_offsets_can_exceed_four_gibibytes() {
        let mut index = 17u32.to_le_bytes().to_vec();
        for i in 0..17 {
            let name = format!("{i:02}.BIN");
            index.extend_from_slice(&(name.len() as u16).to_le_bytes());
            index.extend_from_slice(&(MAX_ASSET_BYTES as u32).to_le_bytes());
            index.extend_from_slice(name.as_bytes());
        }
        let index_offset = HEADER_LEN as u64 + 17 * (MAX_ASSET_BYTES + TAG_LEN) as u64;
        let entries = parse_index(&index, index_offset, false).unwrap();
        assert!(entries[16].offset > u32::MAX as u64);
        assert!(parse_index(&index, index_offset - 1, false).is_err());
        assert!(parse_index(&index, index_offset + 1, false).is_err());
    }

    #[test]
    fn key_files_are_exclusive_and_exact_length() {
        let dir = TestDir::new();
        let key_path = dir.0.join("asset.key");
        generate_key(&key_path).unwrap();
        let original = read_key(&key_path).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&key_path).unwrap().permissions().mode() & 0o077,
                0
            );
        }
        assert!(generate_key(&key_path).is_err());
        assert!(original == read_key(&key_path).unwrap());
        assert!(read_key(&dir.write("short", &[0; 31])).is_err());
        assert!(read_key(&dir.write("long", &[0; 33])).is_err());
    }

    #[test]
    fn pack_creation_preserves_existing_and_removes_partial_output() {
        let dir = TestDir::new();
        let existing = dir.write("existing.pack", b"do not overwrite");
        let source = dir.write("source", b"asset");
        assert!(create_pack(&existing, &TEST_KEY, vec![("a".into(), source.clone())]).is_err());
        assert_eq!(fs::read(&existing).unwrap(), b"do not overwrite");
        let output = dir.0.join("incomplete.pack");
        let inputs = vec![("a".into(), source), ("b".into(), dir.0.join("missing"))];
        assert!(create_pack(&output, &TEST_KEY, inputs).is_err());
        assert!(!output.exists());
    }
}
