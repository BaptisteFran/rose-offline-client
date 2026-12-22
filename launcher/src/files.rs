use std::{
    fs::{self, File, OpenOptions},
    io::{self, ErrorKind, Read, Write},
    path::{Path, PathBuf},
};

use anyhow::{anyhow, bail, ensure, Context, Result};
use ring::{
    digest::{self, SHA256},
    rand::{SecureRandom, SystemRandom},
};

use crate::manifest::{hex_encode, Artifact};

pub fn open_regular(path: &Path) -> Result<File> {
    let context = || format!("opening {}", path.display());
    ensure!(
        path.symlink_metadata().with_context(context)?.is_file(),
        "not a regular file: {}",
        path.display()
    );
    File::open(path).with_context(context)
}

pub fn read_limited(reader: impl Read, limit: u64) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    reader
        .take(limit.saturating_add(1))
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= limit, "input exceeds {limit} bytes");
    Ok(bytes)
}

pub fn hash_copy(reader: impl Read, writer: impl Write, limit: u64) -> Result<Artifact> {
    hash_copy_with_progress(reader, writer, limit, |_| {})
}

/// Reports each chunk's byte count after it is written.
pub(crate) fn hash_copy_with_progress(
    mut reader: impl Read,
    mut writer: impl Write,
    limit: u64,
    mut on_copied: impl FnMut(u64),
) -> Result<Artifact> {
    let mut digest = digest::Context::new(&SHA256);
    let mut buffer = vec![0_u8; 128 * 1024];
    let mut size = 0_u64;
    loop {
        let count = match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(count) => count,
            Err(error) if error.kind() == ErrorKind::Interrupted => continue,
            Err(error) => return Err(error).context("reading artifact"),
        };
        size = size
            .checked_add(count as u64)
            .context("artifact size overflow")?;
        ensure!(size <= limit, "artifact exceeds {limit} bytes");
        let chunk = &buffer[..count];
        writer.write_all(chunk).context("writing artifact")?;
        digest.update(chunk);
        on_copied(count as u64);
    }
    Ok(Artifact {
        sha256: hex_encode(digest.finish().as_ref()),
        size,
    })
}

pub fn verify_file(path: &Path, artifact: &Artifact) -> Result<()> {
    let file = open_regular(path)?;
    let size = file.metadata()?.len();
    ensure!(
        size == artifact.size,
        "incorrect size for {} (expected {}, got {size})",
        path.display(),
        artifact.size
    );
    let actual = hash_copy(file, io::sink(), artifact.size)
        .with_context(|| format!("verifying {}", path.display()))?;
    ensure!(
        actual == *artifact,
        "incorrect SHA-256 or size for {}",
        path.display()
    );
    Ok(())
}

pub struct StagedFile {
    path: PathBuf,
    file: Option<File>,
}

impl StagedFile {
    pub fn new(dir: &Path) -> Result<Self> {
        let random = SystemRandom::new();
        for _ in 0..8 {
            let mut id = [0_u8; 16];
            random
                .fill(&mut id)
                .map_err(|_| anyhow!("could not name a staged file"))?;
            let path = dir.join(format!(".rose-staged-{}", hex_encode(&id)));
            match create_new(&path) {
                Ok(file) => {
                    return Ok(Self {
                        path,
                        file: Some(file),
                    })
                }
                Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
                Err(error) => {
                    return Err(error)
                        .with_context(|| format!("creating a staged file in {}", dir.display()))
                }
            }
        }
        bail!("could not create a unique staged file in {}", dir.display());
    }

    pub fn writer(&mut self) -> &mut File {
        self.file
            .as_mut()
            .expect("staged file is open until commit")
    }

    pub fn commit(mut self, path: &Path, executable: bool) -> Result<()> {
        let file = self.file.take().expect("staged file is open until commit");
        #[cfg(unix)]
        if executable {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(fs::Permissions::from_mode(0o700))?;
        }
        #[cfg(not(unix))]
        let _ = executable;
        file.sync_all().context("syncing staged file")?;
        drop(file);
        fs::rename(&self.path, path).with_context(|| format!("activating {}", path.display()))?;
        // The rename is already visible; directory fsync is best-effort where supported.
        #[cfg(unix)]
        if let Some(parent) = path.parent() {
            let _ = File::open(parent).and_then(|dir| dir.sync_all());
        }
        Ok(())
    }
}

impl Drop for StagedFile {
    fn drop(&mut self) {
        // Close before removing so a failed update can clean up on Windows too.
        drop(self.file.take());
        let _ = fs::remove_file(&self.path);
    }
}

pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path.parent().context("file has no parent directory")?;
    let mut staged = StagedFile::new(parent)?;
    staged.writer().write_all(bytes)?;
    staged.commit(path, false)
}

pub fn write_new(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut file = create_new(path).with_context(|| format!("creating {}", path.display()))?;
    let result = file.write_all(bytes).and_then(|_| file.sync_all());
    drop(file);
    if let Err(error) = result {
        let _ = fs::remove_file(path);
        return Err(error).with_context(|| format!("writing {}", path.display()));
    }
    Ok(())
}

fn create_new(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}

pub fn lock_directory(dir: &Path) -> Result<File> {
    let path = dir.join(".rose-update.lock");
    match path.symlink_metadata() {
        Ok(metadata) => ensure!(
            metadata.is_file(),
            "not a regular lock file: {}",
            path.display()
        ),
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => return Err(error).with_context(|| format!("checking {}", path.display())),
    }
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options
        .open(&path)
        .with_context(|| format!("opening lock {}", path.display()))?;
    file.try_lock()
        .with_context(|| format!("another process may already be updating {}", dir.display()))?;
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_copy_reports_bytes_written_per_chunk() {
        let reader = b"abc".as_slice().chain(b"de".as_slice());
        let mut output = Vec::new();
        let mut copied = Vec::new();
        let artifact =
            hash_copy_with_progress(reader, &mut output, 5, |count| copied.push(count)).unwrap();

        assert_eq!(copied, [3, 2]);
        assert_eq!(output, b"abcde");
        assert_eq!(artifact.size, 5);
        assert_eq!(
            artifact.sha256,
            hex_encode(digest::digest(&SHA256, &output).as_ref())
        );
    }

    #[test]
    fn hash_copy_does_not_report_bytes_rejected_by_the_limit() {
        let reader = b"abc".as_slice().chain(b"de".as_slice());
        let mut output = Vec::new();
        let mut copied = Vec::new();
        let error = hash_copy_with_progress(reader, &mut output, 4, |count| copied.push(count))
            .unwrap_err();

        assert_eq!(error.to_string(), "artifact exceeds 4 bytes");
        assert_eq!(copied, [3]);
        assert_eq!(output, b"abc");
    }
}
