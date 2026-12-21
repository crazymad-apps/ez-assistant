//! Host 唯一图片嗅探、解码、模型预处理与缩略图实现。

use crate::platform;
use std::{
    fs,
    io::{BufReader, Cursor, Write},
    path::{Component, Path, PathBuf},
    sync::Arc,
};

use agent_model::{
    ModelError, ModelImagePreparation, ModelImagePreparationFuture, ModelImagePreprocessor,
    ModelImageResource, PreparedModelImage,
};
use agent_tools::{
    ImageMaterializationFuture, ImageMaterializer, ImageMaterializerError, ReadImageRequest,
};
use agent_types::ToolImageReference;
use image::{
    AnimationDecoder, DynamicImage, GenericImageView, ImageDecoder, ImageFormat, ImageReader, Rgb,
    RgbImage,
    codecs::{gif::GifDecoder, jpeg::JpegEncoder, png::PngDecoder, webp::WebPDecoder},
    imageops::FilterType,
};
use sha2::{Digest, Sha256};
use thiserror::Error;
use tokio_util::sync::CancellationToken;

const MODEL_MAX_EDGE: u32 = 2_048;
const THUMBNAIL_MAX_EDGE: u32 = 320;
const MAX_SOURCE_PIXELS: u64 = 40_000_000;
const MAX_SOURCE_EDGE: u32 = 16_384;
const MAX_ASPECT_RATIO: u32 = 100;
const MAX_MODEL_BYTES: usize = 5 * 1024 * 1024;
const MAX_SOURCE_BYTES: u64 = 64 * 1024 * 1024;
const BACKGROUND: [u8; 3] = [248, 248, 248];

#[derive(Clone)]
pub(crate) struct SessionImageMaterializer {
    directory: PathBuf,
}

impl SessionImageMaterializer {
    pub(crate) fn new(directory: PathBuf) -> Self {
        Self { directory }
    }
}

impl ImageMaterializer for SessionImageMaterializer {
    fn materialize<'a>(
        &'a self,
        request: ReadImageRequest,
        cancellation: &'a CancellationToken,
    ) -> ImageMaterializationFuture<'a> {
        Box::pin(async move {
            let bytes =
                agent_tools_local::read_binary_file(&request.path, MAX_SOURCE_BYTES, cancellation)
                    .await
                    .map_err(|error| match error {
                        agent_tools_local::BinaryReadError::Cancelled => {
                            ImageMaterializerError::Cancelled
                        }
                        agent_tools_local::BinaryReadError::NotRegularFile => {
                            ImageMaterializerError::InvalidSource
                        }
                        agent_tools_local::BinaryReadError::TooLarge => {
                            ImageMaterializerError::TooLarge
                        }
                        _ => ImageMaterializerError::Failed,
                    })?;
            if cancellation.is_cancelled() {
                return Err(ImageMaterializerError::Cancelled);
            }
            let directory = self.directory.clone();
            let stored =
                tokio::task::spawn_blocking(move || store_tool_image_bytes(&directory, &bytes))
                    .await
                    .map_err(|_| ImageMaterializerError::Failed)?
                    .map_err(|error| match error {
                        ImageResourceError::Animated
                        | ImageResourceError::Unsupported
                        | ImageResourceError::Invalid => ImageMaterializerError::Unsupported,
                        ImageResourceError::Dimensions | ImageResourceError::OutputLimit => {
                            ImageMaterializerError::TooLarge
                        }
                        _ => ImageMaterializerError::Failed,
                    })?;
            Ok(stored)
        })
    }
}

#[derive(Debug, Error)]
pub(crate) enum ImageResourceError {
    #[error("resource is outside the attachment registry boundary")]
    Boundary,
    #[error("resource is unavailable")]
    Unavailable,
    #[error("image format is unsupported")]
    Unsupported,
    #[error("animated images are unsupported")]
    Animated,
    #[error("image dimensions exceed the safe decoding limit")]
    Dimensions,
    #[error("image data is invalid")]
    Invalid,
    #[error("image cannot satisfy the common output limit")]
    OutputLimit,
    #[error("tool image storage conflicts with the expected content")]
    Conflict,
}

/// 按文件签名返回实际 MIME；未知内容仍记录通用二进制类型。
pub(crate) fn sniff_media_type(path: &Path) -> Result<String, ImageResourceError> {
    infer::get_from_path(path)
        .map_err(|_| ImageResourceError::Unavailable)
        .map(|kind| {
            kind.map_or_else(
                || "application/octet-stream".to_owned(),
                |kind| kind.mime_type().to_owned(),
            )
        })
}

#[derive(Clone)]
pub(crate) struct HostModelImagePreprocessor {
    runtime_home: PathBuf,
}

impl HostModelImagePreprocessor {
    pub(crate) fn new(runtime_home: &Path) -> Self {
        Self {
            runtime_home: runtime_home.to_path_buf(),
        }
    }

    fn resolve(&self, readable_path: &str) -> Result<PathBuf, ImageResourceError> {
        let sessions = self.runtime_home.join("data/sessions");
        let candidate = Path::new(readable_path);
        let relative = candidate
            .strip_prefix(&sessions)
            .map_err(|_| ImageResourceError::Boundary)?;
        let parts = relative.components().collect::<Vec<_>>();
        if parts.len() != 4
            || !matches!(parts[0], Component::Normal(_))
            || parts[1].as_os_str() != "attachments"
            || !matches!(parts[2], Component::Normal(_))
            || !matches!(parts[3], Component::Normal(_))
        {
            return Err(ImageResourceError::Boundary);
        }
        let metadata =
            fs::symlink_metadata(candidate).map_err(|_| ImageResourceError::Unavailable)?;
        #[cfg(unix)]
        if !metadata.file_type().is_symlink() && !metadata.file_type().is_file() {
            return Err(ImageResourceError::Boundary);
        }
        #[cfg(windows)]
        if !metadata.file_type().is_file() || platform::is_reparse_or_link(&metadata) {
            return Err(ImageResourceError::Boundary);
        }
        let resolved = fs::canonicalize(candidate).map_err(|_| ImageResourceError::Unavailable)?;
        #[cfg(unix)]
        {
            let blobs = fs::canonicalize(self.runtime_home.join("data/blobs"))
                .map_err(|_| ImageResourceError::Unavailable)?;
            if !resolved.starts_with(blobs) || !resolved.is_file() {
                return Err(ImageResourceError::Boundary);
            }
        }
        #[cfg(windows)]
        {
            // Windows 的稳定视图是 Blob 的只读副本，不会 canonicalize 到 Blob 目录。
            // 逐级拒绝 reparse point，并确认最终文件仍位于当前 Runtime 的 Session 根内。
            for directory in candidate.ancestors().skip(1).take(3) {
                let metadata =
                    fs::symlink_metadata(directory).map_err(|_| ImageResourceError::Unavailable)?;
                if !metadata.is_dir() || platform::is_reparse_or_link(&metadata) {
                    return Err(ImageResourceError::Boundary);
                }
            }
            let sessions =
                fs::canonicalize(sessions).map_err(|_| ImageResourceError::Unavailable)?;
            if !resolved.starts_with(sessions) || !resolved.is_file() {
                return Err(ImageResourceError::Boundary);
            }
        }
        Ok(resolved)
    }

    fn resolve_tool_image(
        &self,
        directory: &str,
        reference: &ToolImageReference,
    ) -> Result<PathBuf, ImageResourceError> {
        let sessions = self.runtime_home.join("data/sessions");
        let directory = Path::new(directory);
        let relative = directory
            .strip_prefix(&sessions)
            .map_err(|_| ImageResourceError::Boundary)?;
        let components = relative.components().collect::<Vec<_>>();
        if components.len() != 2
            || !matches!(components[0], Component::Normal(_))
            || components[1].as_os_str() != "tool-images"
        {
            return Err(ImageResourceError::Boundary);
        }
        validate_tool_image_file(directory, reference)?;
        Ok(directory.join(reference.relative_path()))
    }

    fn resolve_local_file(&self, path: &str) -> Result<PathBuf, ImageResourceError> {
        let candidate = Path::new(path);
        if !candidate.is_absolute() {
            return Err(ImageResourceError::Boundary);
        }
        let metadata = fs::metadata(candidate).map_err(|_| ImageResourceError::Unavailable)?;
        if !metadata.is_file() {
            return Err(ImageResourceError::Boundary);
        }
        Ok(candidate.to_path_buf())
    }
}

impl ModelImagePreprocessor for HostModelImagePreprocessor {
    fn prepare<'a>(
        &'a self,
        resource: &'a ModelImageResource,
        cancellation: &'a CancellationToken,
    ) -> ModelImagePreparationFuture<'a> {
        Box::pin(async move {
            if cancellation.is_cancelled() {
                return Err(ModelError::Cancelled);
            }
            let (path, name, must_be_image) = match resource {
                ModelImageResource::FileReference(reference) => (
                    self.resolve(&reference.readable_path).map_err(|error| {
                        ModelError::Resource(format!(
                            "image `{}`: {error}",
                            reference.original_name
                        ))
                    })?,
                    reference.original_name.clone(),
                    false,
                ),
                ModelImageResource::LocalFile { path } => (
                    self.resolve_local_file(path)
                        .map_err(|error| ModelError::Resource(format!("local image: {error}")))?,
                    Path::new(path)
                        .file_name()
                        .and_then(|name| name.to_str())
                        .unwrap_or("local image")
                        .to_owned(),
                    true,
                ),
                ModelImageResource::ToolImage {
                    directory,
                    reference,
                } => (
                    self.resolve_tool_image(directory, reference)
                        .map_err(|error| ModelError::Resource(format!("tool image: {error}")))?,
                    "tool image".to_owned(),
                    true,
                ),
            };
            let task = tokio::task::spawn_blocking(move || prepare_model_image(&path));
            tokio::select! {
                result = task => match result {
                    Ok(Ok(Some(image))) => Ok(ModelImagePreparation::Image(image)),
                    Ok(Ok(None)) if !must_be_image => Ok(ModelImagePreparation::NotImage),
                    Ok(Ok(None)) => Err(ModelError::Resource("tool image: unsupported image".to_owned())),
                    Ok(Err(error)) => Err(ModelError::Resource(format!("image `{name}`: {error}"))),
                    Err(_) => Err(ModelError::Resource(format!("image `{name}`: preprocessing failed"))),
                },
                () = cancellation.cancelled() => Err(ModelError::Cancelled),
            }
        })
    }
}

pub(crate) fn ensure_thumbnail(readable_path: &Path) -> Result<PathBuf, ImageResourceError> {
    let original = fs::canonicalize(readable_path).map_err(|_| ImageResourceError::Unavailable)?;
    let file_name = original
        .file_name()
        .and_then(|value| value.to_str())
        .ok_or(ImageResourceError::Unavailable)?;
    let thumbnail = original.with_file_name(format!("{file_name}.thumbnail.jpg"));
    if thumbnail.is_file() {
        return Ok(thumbnail);
    }
    let Some(mut image) = decode_normalized(&original)? else {
        return Err(ImageResourceError::Unsupported);
    };
    image = image.resize(THUMBNAIL_MAX_EDGE, THUMBNAIL_MAX_EDGE, FilterType::Lanczos3);
    let bytes = encode_jpeg(&image, 82)?;
    let temporary = thumbnail.with_extension("jpg.part");
    fs::write(&temporary, bytes).map_err(|_| ImageResourceError::Unavailable)?;
    if fs::rename(&temporary, &thumbnail).is_err() && !thumbnail.is_file() {
        return Err(ImageResourceError::Unavailable);
    }
    Ok(thumbnail)
}

fn prepare_model_image(path: &Path) -> Result<Option<PreparedModelImage>, ImageResourceError> {
    let Some(mut image) = decode_normalized(path)? else {
        return Ok(None);
    };
    image = image.resize(MODEL_MAX_EDGE, MODEL_MAX_EDGE, FilterType::Lanczos3);
    for quality in [86, 78, 70, 62, 54, 46] {
        let bytes = encode_jpeg(&image, quality)?;
        if bytes.len() <= MAX_MODEL_BYTES {
            return Ok(Some(PreparedModelImage {
                media_type: "image/jpeg".to_owned(),
                bytes: Arc::from(bytes),
            }));
        }
    }
    Err(ImageResourceError::OutputLimit)
}

pub(crate) fn validate_chat_image(path: &Path) -> Result<(), ImageResourceError> {
    decode_normalized(path)?
        .map(|_| ())
        .ok_or(ImageResourceError::Unsupported)
}

fn decode_normalized(path: &Path) -> Result<Option<DynamicImage>, ImageResourceError> {
    // 普通附件共用此入口；先有界嗅探类型，避免把图片限制施加给大型文档。
    if !sniff_media_type(path)?.starts_with("image/") {
        return Ok(None);
    }
    if fs::metadata(path)
        .map_err(|_| ImageResourceError::Unavailable)?
        .len()
        > MAX_SOURCE_BYTES
    {
        return Err(ImageResourceError::Dimensions);
    }
    let bytes = fs::read(path).map_err(|_| ImageResourceError::Unavailable)?;
    decode_normalized_bytes(&bytes)
}

fn decode_normalized_bytes(bytes: &[u8]) -> Result<Option<DynamicImage>, ImageResourceError> {
    if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > MAX_SOURCE_BYTES {
        return Err(ImageResourceError::Dimensions);
    }
    let media_type = sniff_media_type_bytes(bytes);
    let format = match media_type.as_str() {
        "image/jpeg" => ImageFormat::Jpeg,
        "image/png" => ImageFormat::Png,
        "image/webp" => ImageFormat::WebP,
        "image/gif" => ImageFormat::Gif,
        value if value.starts_with("image/") => return Ok(None),
        _ => return Ok(None),
    };
    reject_animation(format, bytes)?;
    let mut decoder = ImageReader::with_format(Cursor::new(bytes), format)
        .into_decoder()
        .map_err(|_| ImageResourceError::Invalid)?;
    let (width, height) = decoder.dimensions();
    let pixels = u64::from(width).saturating_mul(u64::from(height));
    if width == 0
        || height == 0
        || width > MAX_SOURCE_EDGE
        || height > MAX_SOURCE_EDGE
        || pixels > MAX_SOURCE_PIXELS
        || width.max(height) / width.min(height) > MAX_ASPECT_RATIO
    {
        return Err(ImageResourceError::Dimensions);
    }
    let orientation = decoder
        .orientation()
        .map_err(|_| ImageResourceError::Invalid)?;
    let mut image = DynamicImage::from_decoder(decoder).map_err(|_| ImageResourceError::Invalid)?;
    image.apply_orientation(orientation);
    Ok(Some(composite_alpha(image)))
}

fn sniff_media_type_bytes(bytes: &[u8]) -> String {
    infer::get(bytes).map_or_else(
        || "application/octet-stream".to_owned(),
        |kind| kind.mime_type().to_owned(),
    )
}

/// 校验并保存一份已读取的静态图片原始字节，返回 Session 内稳定引用。
pub(crate) fn store_tool_image_bytes(
    directory: &Path,
    bytes: &[u8],
) -> Result<ToolImageReference, ImageResourceError> {
    let media_type = sniff_media_type_bytes(bytes);
    if decode_normalized_bytes(bytes)?.is_none() {
        return Err(ImageResourceError::Unsupported);
    }
    let digest = Sha256::digest(bytes);
    let hash = digest
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    let extension = match media_type.as_str() {
        "image/jpeg" => "jpg",
        "image/png" => "png",
        "image/webp" => "webp",
        "image/gif" => "gif",
        _ => return Err(ImageResourceError::Unsupported),
    };
    let reference = ToolImageReference::new(format!("{hash}.{extension}"), media_type)
        .map_err(|_| ImageResourceError::Invalid)?;
    commit_tool_image(directory, bytes, &reference)?;
    Ok(reference)
}

/// 验证一个引用在指定 Session 根下仍是匹配哈希、MIME 与解码限制的普通文件。
pub(crate) fn validate_tool_image_file(
    directory: &Path,
    reference: &ToolImageReference,
) -> Result<(), ImageResourceError> {
    let bytes = read_tool_image_bytes(directory, reference)?;
    let actual = store_reference_for_bytes(&bytes)?;
    if &actual != reference {
        return Err(ImageResourceError::Conflict);
    }
    Ok(())
}

/// 为详情预览读取原始图片，只重验稳定内容身份，不重复执行首次写入时的完整图片解码。
pub(crate) fn read_tool_image_for_preview(
    directory: &Path,
    reference: &ToolImageReference,
) -> Result<Vec<u8>, ImageResourceError> {
    let bytes = read_tool_image_bytes(directory, reference)?;
    let actual = reference_for_encoded_bytes(&bytes)?;
    if &actual != reference {
        return Err(ImageResourceError::Conflict);
    }
    Ok(bytes)
}

fn read_tool_image_bytes(
    directory: &Path,
    reference: &ToolImageReference,
) -> Result<Vec<u8>, ImageResourceError> {
    let path = directory.join(reference.relative_path());
    let metadata = fs::symlink_metadata(&path).map_err(|_| ImageResourceError::Unavailable)?;
    if !metadata.file_type().is_file() || metadata.len() > MAX_SOURCE_BYTES {
        return Err(ImageResourceError::Unavailable);
    }
    fs::read(&path).map_err(|_| ImageResourceError::Unavailable)
}

/// 将源 Session 的稳定图片复制到目标 Session，不建立跨 Session 链接或引用计数。
/// 源图片首次落盘时已完成完整解码与尺寸限制校验；复制阶段按稳定内容哈希与 MIME 复核，
/// 避免长会话 Fork 对全部历史图片重复执行耗时的像素解码与逐文件目录 fsync。
pub(crate) fn copy_tool_image(
    source_directory: &Path,
    target_directory: &Path,
    reference: &ToolImageReference,
) -> Result<(), ImageResourceError> {
    let bytes = read_tool_image_for_preview(source_directory, reference)?;
    commit_copied_tool_image(target_directory, &bytes, reference)
}

pub(crate) fn copy_tool_image_if_valid(
    source_directory: &Path,
    target_directory: &Path,
    reference: &ToolImageReference,
) -> Result<bool, ImageResourceError> {
    let Ok(bytes) = read_tool_image_for_preview(source_directory, reference) else {
        return Ok(false);
    };
    commit_copied_tool_image(target_directory, &bytes, reference)?;
    Ok(true)
}

fn store_reference_for_bytes(bytes: &[u8]) -> Result<ToolImageReference, ImageResourceError> {
    if decode_normalized_bytes(bytes)?.is_none() {
        return Err(ImageResourceError::Unsupported);
    }
    reference_for_encoded_bytes(bytes)
}

fn reference_for_encoded_bytes(bytes: &[u8]) -> Result<ToolImageReference, ImageResourceError> {
    let media_type = sniff_media_type_bytes(bytes);
    let digest = Sha256::digest(bytes);
    let hash = digest
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    let extension = match media_type.as_str() {
        "image/jpeg" => "jpg",
        "image/png" => "png",
        "image/webp" => "webp",
        "image/gif" => "gif",
        _ => return Err(ImageResourceError::Unsupported),
    };
    ToolImageReference::new(format!("{hash}.{extension}"), media_type)
        .map_err(|_| ImageResourceError::Invalid)
}

fn commit_tool_image(
    directory: &Path,
    bytes: &[u8],
    reference: &ToolImageReference,
) -> Result<(), ImageResourceError> {
    let metadata = fs::symlink_metadata(directory).map_err(|_| ImageResourceError::Unavailable)?;
    if !metadata.file_type().is_dir() {
        return Err(ImageResourceError::Boundary);
    }
    let target = directory.join(reference.relative_path());
    if target.exists() {
        return validate_tool_image_file(directory, reference);
    }

    let mut random = [0_u8; 16];
    getrandom::fill(&mut random).map_err(|_| ImageResourceError::Unavailable)?;
    let suffix = random
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    let temporary = directory.join(format!(".{suffix}.part"));
    let mut options = fs::OpenOptions::new();
    options.create_new(true).write(true);
    platform::apply_private_open_options(&mut options);
    let mut file = options
        .open(&temporary)
        .map_err(|_| ImageResourceError::Unavailable)?;
    let result = (|| {
        file.write_all(bytes)
            .map_err(|_| ImageResourceError::Unavailable)?;
        file.sync_all()
            .map_err(|_| ImageResourceError::Unavailable)?;
        match fs::hard_link(&temporary, &target) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                validate_tool_image_file(directory, reference)?;
            }
            Err(_) => return Err(ImageResourceError::Unavailable),
        }
        platform::set_private_readonly_at(&target).map_err(|_| ImageResourceError::Unavailable)?;
        platform::sync_directory(directory).map_err(|_| ImageResourceError::Unavailable)?;
        read_tool_image_for_preview(directory, reference).map(|_| ())
    })();
    drop(file);
    let _ = fs::remove_file(&temporary);
    result
}

/// 批量复制已核实内容哈希的稳定图片；调用方在批次末尾统一 sync_directory。
fn commit_copied_tool_image(
    directory: &Path,
    bytes: &[u8],
    reference: &ToolImageReference,
) -> Result<(), ImageResourceError> {
    let metadata = fs::symlink_metadata(directory).map_err(|_| ImageResourceError::Unavailable)?;
    if !metadata.file_type().is_dir() {
        return Err(ImageResourceError::Boundary);
    }
    let target = directory.join(reference.relative_path());
    if target.exists() {
        return read_tool_image_for_preview(directory, reference).map(|_| ());
    }

    let mut random = [0_u8; 16];
    getrandom::fill(&mut random).map_err(|_| ImageResourceError::Unavailable)?;
    let suffix = random
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    let temporary = directory.join(format!(".{suffix}.part"));
    let mut options = fs::OpenOptions::new();
    options.create_new(true).write(true);
    platform::apply_private_open_options(&mut options);
    let mut file = options
        .open(&temporary)
        .map_err(|_| ImageResourceError::Unavailable)?;
    let result = (|| {
        file.write_all(bytes)
            .map_err(|_| ImageResourceError::Unavailable)?;
        match fs::hard_link(&temporary, &target) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                read_tool_image_for_preview(directory, reference)?;
            }
            Err(_) => return Err(ImageResourceError::Unavailable),
        }
        platform::set_private_readonly_at(&target).map_err(|_| ImageResourceError::Unavailable)?;
        Ok(())
    })();
    drop(file);
    let _ = fs::remove_file(&temporary);
    result
}

fn reject_animation(format: ImageFormat, bytes: &[u8]) -> Result<(), ImageResourceError> {
    let animated = match format {
        ImageFormat::Gif => {
            let decoder = GifDecoder::new(BufReader::new(Cursor::new(bytes)))
                .map_err(|_| ImageResourceError::Invalid)?;
            validate_dimensions(decoder.dimensions())?;
            decoder.into_frames().take(2).count() > 1
        }
        ImageFormat::Png => PngDecoder::new(Cursor::new(bytes))
            .map_err(|_| ImageResourceError::Invalid)?
            .is_apng()
            .map_err(|_| ImageResourceError::Invalid)?,
        ImageFormat::WebP => WebPDecoder::new(BufReader::new(Cursor::new(bytes)))
            .map_err(|_| ImageResourceError::Invalid)?
            .has_animation(),
        _ => false,
    };
    if animated {
        Err(ImageResourceError::Animated)
    } else {
        Ok(())
    }
}

fn validate_dimensions((width, height): (u32, u32)) -> Result<(), ImageResourceError> {
    let pixels = u64::from(width).saturating_mul(u64::from(height));
    if width == 0
        || height == 0
        || width > MAX_SOURCE_EDGE
        || height > MAX_SOURCE_EDGE
        || pixels > MAX_SOURCE_PIXELS
        || width.max(height) / width.min(height) > MAX_ASPECT_RATIO
    {
        return Err(ImageResourceError::Dimensions);
    }
    Ok(())
}

fn composite_alpha(image: DynamicImage) -> DynamicImage {
    let rgba = image.to_rgba8();
    let (width, height) = rgba.dimensions();
    let mut rgb = RgbImage::new(width, height);
    for (x, y, pixel) in rgba.enumerate_pixels() {
        let alpha = u16::from(pixel[3]);
        let inverse = 255 - alpha;
        let blend = |channel: usize| {
            ((u16::from(pixel[channel]) * alpha + u16::from(BACKGROUND[channel]) * inverse + 127)
                / 255) as u8
        };
        rgb.put_pixel(x, y, Rgb([blend(0), blend(1), blend(2)]));
    }
    DynamicImage::ImageRgb8(rgb)
}

fn encode_jpeg(image: &DynamicImage, quality: u8) -> Result<Vec<u8>, ImageResourceError> {
    let rgb = image.to_rgb8();
    let (width, height) = image.dimensions();
    let mut output = Vec::new();
    JpegEncoder::new_with_quality(&mut output, quality)
        .encode(&rgb, width, height, image::ExtendedColorType::Rgb8)
        .map_err(|_| ImageResourceError::Invalid)?;
    Ok(output)
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use std::os::unix::fs::MetadataExt as _;
    use std::sync::Arc;

    use image::{
        Delay, Frame,
        codecs::gif::{GifEncoder, Repeat},
    };

    use super::*;

    #[test]
    fn transparent_png_is_normalized_to_bounded_jpeg() {
        let directory = tempfile::tempdir().expect("tempdir");
        let path = directory.path().join("transparent.png");
        let mut image = image::RgbaImage::new(32, 16);
        image.put_pixel(0, 0, image::Rgba([255, 0, 0, 128]));
        image.save(&path).expect("save png");

        let prepared = prepare_model_image(&path).expect("prepare").expect("image");
        assert_eq!(prepared.media_type, "image/jpeg");
        assert!(prepared.bytes.len() <= MAX_MODEL_BYTES);
        assert_eq!(&prepared.bytes[..2], &[0xff, 0xd8]);
    }

    #[test]
    fn ordinary_file_is_not_misclassified_as_an_image() {
        let directory = tempfile::tempdir().expect("tempdir");
        let path = directory.path().join("notes.txt");
        fs::write(&path, b"hello").expect("write text");
        assert_eq!(prepare_model_image(&path).expect("prepare"), None);
    }

    #[test]
    fn oversized_non_image_attachments_skip_image_preprocessing() {
        let directory = image_regression_directory();
        for name in ["catalog.xlsx", "disguised.png"] {
            let path = directory.path().join(name);
            fs::write(&path, b"PK\x03\x04spreadsheet fixture").expect("write zip header");
            fs::OpenOptions::new()
                .write(true)
                .open(&path)
                .expect("open fixture")
                .set_len(MAX_SOURCE_BYTES + 1)
                .expect("extend sparse fixture");

            assert_eq!(prepare_model_image(&path).expect("skip non-image"), None);
        }
    }

    #[test]
    fn image_source_limit_applies_even_with_a_spreadsheet_extension() {
        let directory = image_regression_directory();
        let path = directory.path().join("picture.xlsx");
        DynamicImage::new_rgb8(8, 8)
            .save_with_format(&path, ImageFormat::Png)
            .expect("save image fixture");
        assert!(prepare_model_image(&path).expect("prepare image").is_some());
        fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .expect("open image fixture")
            .set_len(MAX_SOURCE_BYTES + 1)
            .expect("extend sparse image");

        assert!(matches!(
            prepare_model_image(&path),
            Err(ImageResourceError::Dimensions)
        ));
    }

    fn image_regression_directory() -> tempfile::TempDir {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.runtime-test");
        fs::create_dir_all(&root).expect("test root");
        tempfile::Builder::new()
            .prefix("image-attachment-")
            .tempdir_in(root)
            .expect("image regression directory")
    }

    #[test]
    fn static_gif_is_supported_but_animation_is_rejected() {
        let directory = tempfile::tempdir().expect("tempdir");
        let static_path = directory.path().join("static.gif");
        DynamicImage::new_rgb8(8, 8)
            .save(&static_path)
            .expect("save static gif");
        assert!(
            prepare_model_image(&static_path)
                .expect("static gif")
                .is_some()
        );

        let animated_path = directory.path().join("animated.gif");
        let file = fs::File::create(&animated_path).expect("create animated gif");
        let mut encoder = GifEncoder::new(file);
        encoder.set_repeat(Repeat::Infinite).expect("repeat");
        encoder
            .encode_frames([
                Frame::from_parts(
                    image::RgbaImage::from_pixel(8, 8, image::Rgba([255, 0, 0, 255])),
                    0,
                    0,
                    Delay::from_numer_denom_ms(100, 1),
                ),
                Frame::from_parts(
                    image::RgbaImage::from_pixel(8, 8, image::Rgba([0, 0, 255, 255])),
                    0,
                    0,
                    Delay::from_numer_denom_ms(100, 1),
                ),
            ])
            .expect("encode animation");
        drop(encoder);

        assert!(matches!(
            prepare_model_image(&animated_path),
            Err(ImageResourceError::Animated)
        ));
    }

    #[test]
    fn dimensions_and_thumbnail_name_follow_common_limits() {
        assert!(validate_dimensions((2_048, 2_048)).is_ok());
        assert!(matches!(
            validate_dimensions((MAX_SOURCE_EDGE + 1, 1)),
            Err(ImageResourceError::Dimensions)
        ));

        let directory = tempfile::tempdir().expect("tempdir");
        let path = directory.path().join("blob-name");
        DynamicImage::new_rgb8(640, 480)
            .save_with_format(&path, ImageFormat::Png)
            .expect("save source");
        let thumbnail = ensure_thumbnail(&path).expect("thumbnail");
        assert_eq!(
            thumbnail.file_name().and_then(|value| value.to_str()),
            Some("blob-name.thumbnail.jpg")
        );
        assert!(thumbnail.is_file());
    }

    #[test]
    fn tool_image_store_deduplicates_and_copies_between_sessions() {
        let root = tempfile::tempdir().expect("tempdir");
        let source = root.path().join("source");
        let target = root.path().join("target");
        fs::create_dir(&source).expect("source directory");
        fs::create_dir(&target).expect("target directory");
        let image_path = root.path().join("fixture.png");
        DynamicImage::new_rgb8(16, 8)
            .save(&image_path)
            .expect("save image");
        let bytes = fs::read(&image_path).expect("read fixture");

        let first = store_tool_image_bytes(&source, &bytes).expect("first store");
        let second = store_tool_image_bytes(&source, &bytes).expect("deduplicated store");
        assert_eq!(first, second);
        assert_eq!(
            fs::read_dir(&source)
                .expect("source entries")
                .collect::<Result<Vec<_>, _>>()
                .expect("entries")
                .len(),
            1
        );
        assert!(
            fs::metadata(source.join(first.relative_path()))
                .expect("stored metadata")
                .permissions()
                .readonly()
        );

        copy_tool_image(&source, &target, &first).expect("copy image");
        validate_tool_image_file(&target, &first).expect("copied image");
        #[cfg(unix)]
        let (source_identity, target_identity) = (
            fs::metadata(source.join(first.relative_path()))
                .expect("source metadata")
                .ino(),
            fs::metadata(target.join(first.relative_path()))
                .expect("target metadata")
                .ino(),
        );
        #[cfg(unix)]
        assert_ne!(source_identity, target_identity);
    }

    #[test]
    fn concurrent_tool_image_stores_publish_one_stable_file() {
        let root = tempfile::tempdir().expect("tempdir");
        let directory = root.path().join("tool-images");
        fs::create_dir(&directory).expect("tool image directory");
        let image_path = root.path().join("fixture.png");
        DynamicImage::new_rgb8(16, 8)
            .save(&image_path)
            .expect("save image");
        let bytes = Arc::new(fs::read(&image_path).expect("read fixture"));
        let directory = Arc::new(directory);

        let handles = (0..8)
            .map(|_| {
                let bytes = Arc::clone(&bytes);
                let directory = Arc::clone(&directory);
                std::thread::spawn(move || {
                    store_tool_image_bytes(&directory, &bytes).expect("store image")
                })
            })
            .collect::<Vec<_>>();
        let references = handles
            .into_iter()
            .map(|handle| handle.join().expect("store thread"))
            .collect::<Vec<_>>();

        assert!(references.windows(2).all(|pair| pair[0] == pair[1]));
        assert_eq!(
            fs::read_dir(directory.as_ref())
                .expect("tool image entries")
                .collect::<Result<Vec<_>, _>>()
                .expect("entries")
                .len(),
            1
        );
    }

    #[test]
    fn tool_image_store_rejects_animation_and_conflicting_stable_target() {
        let root = tempfile::tempdir().expect("tempdir");
        let directory = root.path().join("tool-images");
        fs::create_dir(&directory).expect("tool image directory");
        let animated_path = root.path().join("animated.gif");
        let file = fs::File::create(&animated_path).expect("create animated gif");
        let mut encoder = GifEncoder::new(file);
        encoder
            .encode_frames([
                Frame::new(image::RgbaImage::from_pixel(
                    4,
                    4,
                    image::Rgba([1, 2, 3, 255]),
                )),
                Frame::new(image::RgbaImage::from_pixel(
                    4,
                    4,
                    image::Rgba([4, 5, 6, 255]),
                )),
            ])
            .expect("animated gif");
        drop(encoder);
        assert!(matches!(
            store_tool_image_bytes(&directory, &fs::read(animated_path).expect("gif bytes")),
            Err(ImageResourceError::Animated)
        ));

        let png = root.path().join("fixture.png");
        DynamicImage::new_rgb8(8, 8).save(&png).expect("png");
        let bytes = fs::read(png).expect("png bytes");
        let reference = store_reference_for_bytes(&bytes).expect("reference");
        fs::write(directory.join(reference.relative_path()), b"corrupt").expect("corrupt target");
        assert!(matches!(
            store_tool_image_bytes(&directory, &bytes),
            Err(ImageResourceError::Unsupported | ImageResourceError::Conflict)
        ));
    }

    #[tokio::test]
    async fn model_preprocessor_resolves_tool_images_only_from_a_session_tool_root() {
        let root = tempfile::tempdir().expect("runtime home");
        let directory = root.path().join("data/sessions/session-image/tool-images");
        fs::create_dir_all(&directory).expect("tool image directory");
        let fixture = root.path().join("fixture-tool-image.png");
        DynamicImage::new_rgb8(8, 8)
            .save(&fixture)
            .expect("fixture image");
        let reference =
            store_tool_image_bytes(&directory, &fs::read(&fixture).expect("fixture bytes"))
                .expect("stored image");
        let preprocessor = HostModelImagePreprocessor::new(root.path());
        let resource = ModelImageResource::ToolImage {
            directory: directory.to_string_lossy().into_owned(),
            reference: reference.clone(),
        };

        assert!(matches!(
            preprocessor
                .prepare(&resource, &CancellationToken::new())
                .await,
            Ok(ModelImagePreparation::Image(_))
        ));

        let outside = ModelImageResource::ToolImage {
            directory: root.path().join("outside").to_string_lossy().into_owned(),
            reference,
        };
        assert!(matches!(
            preprocessor
                .prepare(&outside, &CancellationToken::new())
                .await,
            Err(ModelError::Resource(_))
        ));
    }

    #[tokio::test]
    async fn model_preprocessor_accepts_platform_attachment_view() {
        let root = tempfile::tempdir().expect("runtime home");
        let blob = root.path().join("data/blobs/image.png");
        let view = root
            .path()
            .join("data/sessions/session-image/attachments/attachment-image/image.png");
        fs::create_dir_all(blob.parent().expect("blob parent")).expect("blob directory");
        fs::create_dir_all(view.parent().expect("view parent")).expect("view directory");
        DynamicImage::new_rgb8(8, 8)
            .save(&blob)
            .expect("fixture image");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&blob, &view).expect("attachment link");
        #[cfg(windows)]
        fs::copy(&blob, &view).expect("attachment copy");

        #[cfg(unix)]
        let (home, model_view) = (root.path().to_path_buf(), view);
        #[cfg(windows)]
        let (home, model_view) = (
            fs::canonicalize(root.path()).expect("canonical runtime home"),
            fs::canonicalize(view).expect("canonical attachment copy"),
        );
        let preprocessor = HostModelImagePreprocessor::new(&home);
        let resource = ModelImageResource::FileReference(agent_types::FileReference {
            original_name: "image.png".to_owned(),
            readable_path: model_view.to_string_lossy().into_owned(),
        });
        assert!(matches!(
            preprocessor
                .prepare(&resource, &CancellationToken::new())
                .await,
            Ok(ModelImagePreparation::Image(_))
        ));
    }
}
