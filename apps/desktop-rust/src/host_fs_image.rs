//! Confined image reads publish immutable attachments before returning model content.

use super::super::{
    attachments::{self, MediaReference, Mime},
    request_image::Config,
    sessions::{self, AttachmentRead},
};
use super::{parse, target_in, Observations};
use hydra_desktop_rust::files::WorkspaceFiles;
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    fmt, io,
    path::{Path, PathBuf},
};
use tokio::sync::watch;

pub(crate) struct ImageRead {
    pub content: Value,
    pub value: Value,
    pub meta: Value,
    pub workspace_path: Option<PathBuf>,
}

#[derive(Debug)]
pub(crate) struct ImageReadError {
    pub code: &'static str,
    pub message: String,
}

impl ImageReadError {
    fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    pub fn info(&self) -> Value {
        json!({"name":"ImageInputError","code":self.code})
    }

    pub fn unsupported_model() -> Self {
        Self::new("MODEL_DOES_NOT_SUPPORT_IMAGES", "The current model route does not declare image input. Switch to an image-capable model to read images.")
    }
}

impl fmt::Display for ImageReadError {
    fn fmt(&self, output: &mut fmt::Formatter<'_>) -> fmt::Result {
        output.write_str(&self.message)
    }
}

impl std::error::Error for ImageReadError {}

impl From<io::Error> for ImageReadError {
    fn from(error: io::Error) -> Self {
        Self::new("FILE_READ_FAILED", error.to_string())
    }
}

impl From<attachments::Error> for ImageReadError {
    fn from(error: attachments::Error) -> Self {
        Self::new(error.0, error.1)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Arguments {
    file_path: String,
}

fn check_cancel(cancel: &watch::Receiver<bool>) -> Result<(), ImageReadError> {
    if *cancel.borrow() {
        Err(ImageReadError::new("ABORTED", "Image read was cancelled."))
    } else {
        Ok(())
    }
}

/// The calling route must declare image input. Bytes are published before the returned reference is logged.
pub(crate) fn read_image_in(
    profile: &Path,
    root: PathBuf,
    cwd: &Path,
    session: Option<&str>,
    arguments: &str,
    observed: &mut Observations,
    image_model: bool,
    cancel: &watch::Receiver<bool>,
    config: Config,
) -> Result<ImageRead, ImageReadError> {
    let input: Arguments = parse(arguments).map_err(|_| {
        ImageReadError::new(
            "INVALID_ARGS",
            "read_image requires only a nonempty file_path string.",
        )
    })?;
    if input.file_path.trim().is_empty() || input.file_path.len() > 4096 {
        return Err(ImageReadError::new(
            "INVALID_ARGS",
            "file_path must be a nonempty workspace path.",
        ));
    }
    let extension = Path::new(&input.file_path)
        .extension()
        .map(|extension| format!(".{}", extension.to_string_lossy().to_ascii_lowercase()));
    let declared = match extension.as_deref() {
        None => None,
        Some(".png") => Some(Mime::Png),
        Some(".jpg" | ".jpeg") => Some(Mime::Jpeg),
        Some(".webp") => Some(Mime::Webp),
        Some(".gif") => Some(Mime::Gif),
        _ => return Err(ImageReadError::new("IMAGE_UNSUPPORTED_FORMAT", "read_image accepts PNG/JPEG/WebP/GIF files, including extension-less files in those formats.")),
    };
    if !image_model {
        return Err(ImageReadError::unsupported_model());
    }
    check_cancel(cancel)?;
    let requested = Path::new(&input.file_path);
    if let Some(id) = attachments::normalized_image_id(profile, requested) {
        let unavailable = || {
            ImageReadError::new(
                "IMAGE_PATH_UNAVAILABLE",
                "The normalized image path is unavailable to this session.",
            )
        };
        let session = session.ok_or_else(unavailable)?;
        let AttachmentRead::Found(Ok(MediaReference::Image(reference))) =
            sessions::attachment(profile, session, &id, false)?
        else {
            return Err(unavailable());
        };
        reference.read_verified(profile)?;
        check_cancel(cancel)?;
        let reference = serde_json::to_value(reference).map_err(io::Error::other)?;
        return Ok(image_read(input.file_path, reference, None));
    }
    let byte_cap = config.max_image_bytes.min(config.max_message_image_bytes);
    let workspace = WorkspaceFiles::open(root)?;
    let path = target_in(&workspace, cwd, &input.file_path)?;
    let snapshot = workspace.snapshot(&path, byte_cap)
        .map_err(|error| if error.kind() == io::ErrorKind::InvalidInput {
            ImageReadError::new("IMAGE_TOO_LARGE", "The image exceeds the deployment byte limit. Downscale it and read the smaller copy.")
        } else { error.into() })?
        .ok_or_else(|| ImageReadError::new("FILE_READ_FAILED", "The image file does not exist."))?;
    check_cancel(cancel)?;
    let detected = sniff(&snapshot.bytes);
    if declared
        .zip(detected)
        .is_some_and(|(declared, detected)| declared != detected)
    {
        return Err(ImageReadError::new("IMAGE_TYPE_MISMATCH", "The image extension does not match its bytes. Rename the file to match its actual PNG/JPEG/WebP/GIF format."));
    }
    let detected = declared.or(detected).ok_or_else(|| {
        ImageReadError::new(
            "IMAGE_UNSUPPORTED_FORMAT",
            "The file content is not a supported PNG/JPEG/WebP/GIF image.",
        )
    })?;
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned());
    let (reference, objects) =
        attachments::stage_image_bytes(snapshot.bytes, detected, name.as_deref(), config)?;
    check_cancel(cancel)?;
    let reference = serde_json::to_value(reference).map_err(io::Error::other)?;
    objects.publish(profile)?;
    observed.record(path.clone(), snapshot.version);
    Ok(image_read(
        path.to_string_lossy().into_owned(),
        reference,
        Some(path),
    ))
}

fn image_read(absolute: String, reference: Value, workspace_path: Option<PathBuf>) -> ImageRead {
    let text = render(&absolute, &reference);
    ImageRead {
        content: json!([{"type":"text","text":text},{"type":"image","attachment":reference}]),
        value: json!({"path":absolute,"image":reference}),
        meta: json!({"path":absolute}),
        workspace_path,
    }
}

fn sniff(bytes: &[u8]) -> Option<Mime> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some(Mime::Png)
    } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        Some(Mime::Jpeg)
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some(Mime::Gif)
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        Some(Mime::Webp)
    } else {
        None
    }
}

fn render(path: &str, image: &Value) -> String {
    let mut scaling = String::new();
    if let Some(original) = image.get("originalDimensions") {
        let x = original["width"].as_f64().unwrap() / image["width"].as_f64().unwrap();
        let y = original["height"].as_f64().unwrap() / image["height"].as_f64().unwrap();
        let x = format!("{x:.2}");
        let y = format!("{y:.2}");
        let advice = if x == y {
            format!("multiply coordinates by {x}")
        } else {
            format!("multiply x coordinates by {x} and y coordinates by {y}")
        };
        scaling = format!(
            " (downscaled from {}x{} px; {advice} to locate features in the original file)",
            original["width"], original["height"]
        );
    }
    format!("<path>{path}</path>\n<type>image</type>\n<content>\n{} image, {}x{} px, {} bytes{scaling}\n</content>",
        image["mediaType"].as_str().unwrap(),image["width"],image["height"],image["bytes"])
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::{engine::general_purpose::STANDARD, Engine};
    use image::{DynamicImage, ImageFormat};
    use std::io::Cursor;

    fn read_image(
        profile: &Path,
        root: PathBuf,
        session: Option<&str>,
        arguments: &str,
        observed: &mut Observations,
        image_model: bool,
        cancel: &watch::Receiver<bool>,
        config: Config,
    ) -> Result<ImageRead, ImageReadError> {
        read_image_in(
            profile,
            root.clone(),
            &root,
            session,
            arguments,
            observed,
            image_model,
            cancel,
            config,
        )
    }

    #[test]
    fn relative_image_reads_use_the_current_directory_inside_the_original_workspace() {
        let profile = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let child = workspace.path().join("child");
        std::fs::create_dir(&child).unwrap();
        std::fs::write(child.join("image.png"), png(3, 2)).unwrap();
        let (_signal, cancel) = watch::channel(false);
        let output = read_image_in(
            profile.path(),
            workspace.path().into(),
            &child,
            None,
            r#"{"file_path":"image.png"}"#,
            &mut Observations::default(),
            true,
            &cancel,
            Config::default(),
        )
        .unwrap();
        assert_eq!(
            output.workspace_path.as_deref(),
            Some(child.join("image.png").as_path())
        );
        assert!(read_image_in(
            profile.path(),
            workspace.path().into(),
            &child,
            None,
            r#"{"file_path":"../../image.png"}"#,
            &mut Observations::default(),
            true,
            &cancel,
            Config::default(),
        )
        .is_err());
    }

    fn png(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = Cursor::new(Vec::new());
        DynamicImage::new_rgba8(width, height)
            .write_to(&mut bytes, ImageFormat::Png)
            .unwrap();
        bytes.into_inner()
    }

    #[test]
    fn file_image_reads_publish_verified_references_and_extensionless_images() {
        let profile = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let bytes = png(3, 2);
        std::fs::write(workspace.path().join("image.PnG"), &bytes).unwrap();
        std::fs::write(workspace.path().join("image"), &bytes).unwrap();
        let (_signal, cancel) = watch::channel(false);
        let mut observed = Observations::default();
        for path in ["image.PnG", "image"] {
            let result = read_image(
                profile.path(),
                workspace.path().into(),
                None,
                &json!({"file_path":path}).to_string(),
                &mut observed,
                true,
                &cancel,
                Config::default(),
            )
            .unwrap();
            assert!(Path::new(result.value["path"].as_str().unwrap()).is_absolute());
            assert_eq!(result.meta, json!({"path":result.value["path"]}));
            assert_eq!(result.content.as_array().unwrap().len(), 2);
            assert_eq!(result.content[1]["attachment"], result.value["image"]);
            assert_eq!(result.value["image"]["width"], 3);
            assert_eq!(result.value["image"]["height"], 2);
            assert_eq!(result.value["image"]["name"], path);
            assert!(!result.content.to_string().contains("base64"));
            let reference = attachments::Reference::from_value(&result.value["image"]).unwrap();
            assert_eq!(
                reference.base64(profile.path()).unwrap(),
                STANDARD.encode(&bytes)
            );
            assert_eq!(Some(observed.take_touch()), result.workspace_path);
        }
    }

    #[test]
    fn route_argument_and_extension_gates_run_before_workspace_or_attachment_access() {
        let profile = tempfile::tempdir().unwrap();
        let root = profile.path().join("missing-workspace");
        let (_signal, cancel) = watch::channel(false);
        let mut observed = Observations::default();
        for (args, image_model, code) in [
            (
                json!({"file_path":"sample.png"}),
                false,
                "MODEL_DOES_NOT_SUPPORT_IMAGES",
            ),
            (
                json!({"file_path":"sample.bmp"}),
                true,
                "IMAGE_UNSUPPORTED_FORMAT",
            ),
            (
                json!({"file_path":"sample."}),
                true,
                "IMAGE_UNSUPPORTED_FORMAT",
            ),
            (json!({"file_path":" "}), true, "INVALID_ARGS"),
            (
                json!({"file_path":"sample.png","offset":1}),
                true,
                "INVALID_ARGS",
            ),
        ] {
            let result = read_image(
                profile.path(),
                root.clone(),
                None,
                &args.to_string(),
                &mut observed,
                image_model,
                &cancel,
                Config::default(),
            );
            assert_eq!(result.err().unwrap().code, code);
        }
        assert!(!profile.path().join("attachments").exists());
        assert!(!root.exists());
    }

    #[test]
    fn downscaled_images_keep_original_coordinate_dimensions() {
        let profile = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        std::fs::write(workspace.path().join("large.png"), png(3000, 1500)).unwrap();
        let (_signal, cancel) = watch::channel(false);
        let result = read_image(
            profile.path(),
            workspace.path().into(),
            None,
            r#"{"file_path":"large.png"}"#,
            &mut Observations::default(),
            true,
            &cancel,
            Config {
                normalized_image_max_pixels: 2_000_000,
                normalized_image_max_dimension: 2_000,
                ..Config::default()
            },
        )
        .unwrap();
        assert_eq!(result.value["image"]["width"], 2000);
        assert_eq!(result.value["image"]["height"], 1000);
        assert_eq!(
            result.value["image"]["originalDimensions"],
            json!({"width":3000,"height":1500})
        );
        assert!(result.content[0]["text"]
            .as_str()
            .unwrap()
            .contains("multiply coordinates by 1.50"));
        attachments::Reference::from_value(&result.value["image"])
            .unwrap()
            .base64(profile.path())
            .unwrap();
    }

    #[test]
    fn default_normalization_caps_the_long_edge_and_matches_upload_preparation() {
        let profile = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let bytes = png(16_384, 2);
        std::fs::write(workspace.path().join("panorama.png"), &bytes).unwrap();
        let (uploaded, _) = attachments::stage_image_bytes(
            bytes,
            Mime::Png,
            Some("panorama.png"),
            Config::default(),
        )
        .unwrap();
        let (_signal, cancel) = watch::channel(false);
        let mut observed = Observations::default();
        let result = read_image(
            profile.path(),
            workspace.path().into(),
            None,
            r#"{"file_path":"panorama.png"}"#,
            &mut observed,
            true,
            &cancel,
            Config::default(),
        )
        .unwrap();
        assert_eq!(
            result.value["image"],
            serde_json::to_value(uploaded).unwrap()
        );
        assert_eq!(result.value["image"]["width"], 8_192);
        assert_eq!(result.value["image"]["height"], 1);
        assert_eq!(
            result.value["image"]["originalDimensions"],
            json!({"width":16_384,"height":2})
        );
        assert!(result.content[0]["text"]
            .as_str()
            .unwrap()
            .contains("multiply coordinates by 2.00"));
        assert_eq!(Some(observed.take_touch()), result.workspace_path);
    }

    #[test]
    fn workspace_snapshot_honors_both_source_byte_limits_before_publication() {
        let profile = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let bytes = png(3, 2);
        std::fs::write(workspace.path().join("source.png"), &bytes).unwrap();
        let (_signal, cancel) = watch::channel(false);
        for config in [
            Config {
                max_image_bytes: bytes.len() - 1,
                ..Config::default()
            },
            Config {
                max_message_image_bytes: bytes.len() - 1,
                ..Config::default()
            },
        ] {
            let result = read_image(
                profile.path(),
                workspace.path().into(),
                None,
                r#"{"file_path":"source.png"}"#,
                &mut Observations::default(),
                true,
                &cancel,
                config,
            );
            assert_eq!(result.err().unwrap().code, "IMAGE_TOO_LARGE");
            assert!(!profile.path().join("attachments").exists());
        }
    }

    #[test]
    fn corrupt_mismatched_cancelled_and_outside_reads_never_publish_an_image() {
        let profile = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        std::fs::write(workspace.path().join("corrupt.png"), b"\x89PNG\r\n\x1a\n").unwrap();
        std::fs::write(workspace.path().join("mismatch.jpg"), png(1, 1)).unwrap();
        let (signal, cancel) = watch::channel(false);
        for (path, code) in [
            ("corrupt.png", "INVALID_IMAGE"),
            ("mismatch.jpg", "IMAGE_TYPE_MISMATCH"),
            ("missing.png", "FILE_READ_FAILED"),
            ("../outside.png", "FILE_READ_FAILED"),
        ] {
            let result = read_image(
                profile.path(),
                workspace.path().into(),
                None,
                &json!({"file_path":path}).to_string(),
                &mut Observations::default(),
                true,
                &cancel,
                Config::default(),
            );
            assert_eq!(result.err().unwrap().code, code);
        }
        signal.send_replace(true);
        let result = read_image(
            profile.path(),
            workspace.path().into(),
            None,
            r#"{"file_path":"corrupt.png"}"#,
            &mut Observations::default(),
            true,
            &cancel,
            Config::default(),
        );
        assert_eq!(result.err().unwrap().code, "ABORTED");
        assert!(!profile.path().join("attachments").exists());
    }
}
