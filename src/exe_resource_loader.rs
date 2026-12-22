use anyhow::{ensure, Result};
use bevy::{
    asset::{AssetLoader, LoadContext, LoadedAsset},
    reflect::{TypePath, TypeUuid},
    utils::BoxedFuture,
    window::{CursorIcon, CursorIconCustom},
};

#[derive(Clone, Default)]
pub struct ExeResourceLoader;

#[derive(Debug, TypeUuid, TypePath, Clone)]
#[uuid = "dda4ba39-576d-4863-a8b4-ca73cedcfbcd"]
pub struct ExeResourceCursor {
    pub cursor: CursorIcon,
}

impl AssetLoader for ExeResourceLoader {
    fn load<'a>(
        &'a self,
        bytes: &'a [u8],
        load_context: &'a mut LoadContext,
    ) -> BoxedFuture<'a, anyhow::Result<()>> {
        Box::pin(async move {
            let file = pelite::PeFile::from_bytes(bytes)?;
            for cursor in file.resources()?.cursors() {
                let Ok((name, cursor)) = cursor else {
                    continue;
                };
                let pelite::resources::Name::Id(id) = name else {
                    continue;
                };

                let mut buffer = Vec::new();
                cursor.write(&mut buffer)?;

                let mut reader = image::io::Reader::new(std::io::Cursor::new(&buffer));
                reader.set_format(image::ImageFormat::Ico);
                reader.no_limits();
                let dyn_img = reader.decode()?;

                let image::DynamicImage::ImageRgba8(image_buffer) = dyn_img else {
                    return Err(anyhow::anyhow!("Unexpected .ico format"));
                };

                let (hotspot_x, hotspot_y) = cursor.hotspot(0).unwrap();
                let bgra: Vec<u8> = image_buffer
                    .chunks_exact(4)
                    .flat_map(|rgba| [rgba[2], rgba[1], rgba[0], rgba[3]])
                    .collect();

                let cursor = CursorIcon::Custom(CursorIconCustom {
                    hotspot_x: hotspot_x as u32,
                    hotspot_y: hotspot_y as u32,
                    width: image_buffer.width(),
                    height: image_buffer.height(),
                    data: bgra.into(),
                });

                load_context.set_labeled_asset(
                    &format!("cursor_{}", id),
                    LoadedAsset::new(ExeResourceCursor { cursor }),
                );
            }

            Ok(())
        })
    }

    fn extensions(&self) -> &[&str] {
        &["exe"]
    }
}

#[derive(Default)]
pub struct CursorFileLoader;

impl AssetLoader for CursorFileLoader {
    fn load<'a>(
        &'a self,
        bytes: &'a [u8],
        load_context: &'a mut LoadContext,
    ) -> BoxedFuture<'a, Result<()>> {
        Box::pin(async move {
            let cursor = decode_cursor_file(bytes)?;
            load_context.set_default_asset(LoadedAsset::new(ExeResourceCursor { cursor }));
            Ok(())
        })
    }

    fn extensions(&self) -> &[&str] {
        &["cur"]
    }
}

fn decode_cursor_file(bytes: &[u8]) -> Result<CursorIcon> {
    ensure!(
        bytes.len() >= 22 && bytes[..6] == [0, 0, 2, 0, 1, 0],
        "expected a single-image CUR file"
    );
    let x = u32::from(u16::from_le_bytes([bytes[10], bytes[11]]));
    let y = u32::from(u16::from_le_bytes([bytes[12], bytes[13]]));
    // CUR and ICO use the same image encoding, but the CUR directory entry
    // stores a hotspot instead of the ICO plane and bit-depth fields.
    let mut ico = bytes.to_vec();
    ico[2] = 1;
    ico[10..14].copy_from_slice(&[1, 0, 0, 0]);
    let image = image::load_from_memory_with_format(&ico, image::ImageFormat::Ico)?.into_rgba8();
    ensure!(
        x < image.width() && y < image.height(),
        "invalid CUR hotspot"
    );
    let (width, height) = image.dimensions();
    let mut pixels = image.into_raw();
    for pixel in pixels.chunks_exact_mut(4) {
        pixel.swap(0, 2);
    }
    Ok(CursorIcon::Custom(CursorIconCustom {
        hotspot_x: x,
        hotspot_y: y,
        width,
        height,
        data: pixels.into(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_header_cannot_be_truncated() {
        assert!(decode_cursor_file(&[0, 0, 2, 0, 1, 0]).is_err());
    }

    #[test]
    #[ignore = "requires RoseBrowser's extracted cursor assets"]
    fn local_rosebrowser_cursors_preserve_their_hotspot() -> Result<()> {
        let dir =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../rosebrowser/client/data/RES");
        for (file, width, x, y) in [("DEFAULT.CUR", 32, 0, 0), ("CURSOR1.CUR", 48, 21, 39)] {
            let CursorIcon::Custom(cursor) = decode_cursor_file(&std::fs::read(dir.join(file))?)?
            else {
                anyhow::bail!("expected a custom cursor");
            };
            assert_eq!(
                (
                    cursor.width,
                    cursor.height,
                    cursor.hotspot_x,
                    cursor.hotspot_y
                ),
                (width, width, x, y)
            );
        }
        Ok(())
    }
}
