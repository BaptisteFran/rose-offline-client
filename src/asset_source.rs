use std::{io::ErrorKind, path::Path};

use anyhow::{Context, Result};
use rose_file_readers::{VfsError, VfsFile, VirtualFilesystem};
use serde::de::DeserializeOwned;

pub(crate) use rose_asset_pack::{
    CLIENT_CATALOGS_PREFIX, ITEM_ICON_SHEETS_PREFIX, NATIVE_PREFIX, SHARED_CATALOGS_PREFIX,
};

#[derive(Clone, Copy)]
pub(crate) enum AssetDirectory<'a> {
    Loose(&'a Path),
    Packed(&'a VirtualFilesystem, &'static str),
}

impl AssetDirectory<'_> {
    pub(crate) fn describe(&self, name: &str) -> String {
        match self {
            Self::Loose(path) => path.join(name).display().to_string(),
            Self::Packed(_, prefix) => format!("{prefix}/{name}"),
        }
    }

    pub(crate) fn read(&self, name: &str) -> Result<Vec<u8>> {
        let bytes = match self {
            Self::Loose(path) => std::fs::read(path.join(name)).map_err(anyhow::Error::from),
            Self::Packed(vfs, prefix) => {
                vfs.open_file(&format!("{prefix}/{name}"))
                    .map(|file| match file {
                        VfsFile::Buffer(buffer) => buffer,
                        VfsFile::View(bytes) => bytes.to_vec(),
                    })
            }
        };
        bytes.with_context(|| format!("failed to read {}", self.describe(name)))
    }

    pub(crate) fn read_optional(&self, name: &str) -> Result<Option<Vec<u8>>> {
        match self.read(name) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(error)
                if matches!(
                    error.downcast_ref::<VfsError>(),
                    Some(VfsError::FileNotFound(_))
                ) || error
                    .downcast_ref::<std::io::Error>()
                    .is_some_and(|error| error.kind() == ErrorKind::NotFound) =>
            {
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }

    pub(crate) fn read_json<T: DeserializeOwned>(&self, name: &str) -> Result<T> {
        serde_json::from_slice(&self.read(name)?)
            .with_context(|| format!("failed to parse {}", self.describe(name)))
    }
}

pub(crate) fn read_native_asset(vfs: &VirtualFilesystem, relative_path: &str) -> Result<Vec<u8>> {
    AssetDirectory::Packed(vfs, NATIVE_PREFIX).read(relative_path)
}
