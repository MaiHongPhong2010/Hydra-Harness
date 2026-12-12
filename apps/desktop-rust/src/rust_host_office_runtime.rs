//! The shared native document runtime admits only files readable by the calling Session.

use serde_json::{json, Value};
use std::{
    io,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::{
    sync::{watch, Semaphore, SemaphorePermit},
    task::JoinHandle,
};

use super::{Chat, Driver, NativePlugin, Step, Surface};
use crate::{
    attachments, fs_tools, office_config, office_engine, office_poppler, office_skill,
    office_storage, office_tools, request_image,
};

pub(super) struct Runtime {
    engine: Option<office_engine::Engine>,
    poppler: Option<office_poppler::Poppler>,
    store: office_storage::Store,
    config: office_config::Config,
    active: Semaphore,
    queued: Semaphore,
    reap: JoinHandle<()>,
}

pub(super) struct ToolOutput {
    pub content: Value,
    pub value: Value,
}

impl Runtime {
    pub fn open(profile: &Path, config: office_config::Config) -> io::Result<Option<Self>> {
        let engine = office_engine::Engine::from_environment()?;
        let poppler = office_poppler::Poppler::from_environment()?;
        if engine.is_none() && poppler.is_none() {
            return Ok(None);
        }
        let retention = Duration::from_millis(config.output_retention_ms);
        let store = office_storage::Store::open(
            profile,
            office_storage::Config {
                max_input_bytes: config.max_input_bytes,
                max_output_bytes: config.max_output_bytes,
                max_retained_bytes: config.max_output_store_bytes,
                retention,
            },
        )
        .map_err(io::Error::other)?;
        let expire = store.clone();
        let reap = tokio::runtime::Handle::try_current()
            .map_err(io::Error::other)?
            .spawn(async move {
                let interval = retention
                    .min(Duration::from_secs(60))
                    .max(Duration::from_secs(1));
                loop {
                    tokio::time::sleep(interval).await;
                    let expire = expire.clone();
                    if tokio::task::spawn_blocking(move || expire.expire())
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
            });
        Ok(Some(Self {
            engine,
            poppler,
            store,
            config,
            reap,
            active: Semaphore::new(config.max_concurrent_conversions),
            queued: Semaphore::new(config.max_queued_jobs),
        }))
    }

    async fn admit(
        &self,
        cancel: &watch::Receiver<bool>,
    ) -> Result<SemaphorePermit<'_>, office_tools::Error> {
        if *cancel.borrow() {
            return Err(canceled());
        }
        if let Ok(permit) = self.active.try_acquire() {
            return Ok(permit);
        }
        let _queued = self.queued.try_acquire().map_err(|_| {
            office_tools::Error::office(
                "OFFICE_BUSY",
                "The Office conversion queue is full. Retry after another operation finishes.",
            )
        })?;
        let mut cancel = cancel.clone();
        tokio::select! {
            biased;
            _ = cancel.wait_for(|ready| *ready) => Err(canceled()),
            permit = self.active.acquire() => permit.map_err(|_| unavailable()),
        }
    }

    pub async fn release(&self, owner: &str) {
        let store = self.store.clone();
        let owner = owner.to_owned();
        if !matches!(
            tokio::task::spawn_blocking(move || store.release(&owner)).await,
            Ok(Ok(()))
        ) {
            eprintln!(
                "hydra: could not release all temporary Office outputs for the deleted session"
            );
        }
    }

    pub async fn dispose(&self) {
        self.reap.abort();
        let store = self.store.clone();
        if !matches!(
            tokio::task::spawn_blocking(move || store.dispose()).await,
            Ok(Ok(()))
        ) {
            eprintln!("hydra: could not clean all temporary Office outputs");
        }
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        self.reap.abort();
    }
}

impl Chat {
    pub(super) fn office_active(&self, id: &str, header: Option<&Value>) -> bool {
        self.live
            .lock()
            .unwrap()
            .get_mut(id)
            .is_some_and(|session| {
                session
                    .office_activation
                    .get_or_insert_with(|| office_skill::Activation::restore(header))
                    .active()
            })
    }

    pub(super) fn activate_office(&self, id: &str) {
        if let Some(session) = self.live.lock().unwrap().get_mut(id) {
            session
                .office_activation
                .get_or_insert_with(office_skill::Activation::default)
                .activate();
        }
    }

    pub(super) fn office_skill_matches(&self, driver: &Driver, name: &str) -> bool {
        self.native_plugins.enabled(NativePlugin::OfficeKit)
            && driver.settings.as_ref().is_some_and(|settings| {
                settings
                    .office_tools()
                    .activation_skills
                    .iter()
                    .any(|candidate| candidate == name)
            })
    }

    pub(super) fn activate_office_for_skill(&self, id: &str, driver: &Driver, arguments: &str) {
        if let Ok(value) = serde_json::from_str::<Value>(arguments) {
            if value["name"]
                .as_str()
                .is_some_and(|name| self.office_skill_matches(driver, name))
            {
                self.activate_office(id);
            }
        }
    }

    pub(super) async fn office_call(
        &self,
        step: &Step<'_>,
        driver: &Driver,
        tool: office_tools::Tool,
        arguments: &str,
        cancel: &watch::Receiver<bool>,
    ) -> Result<ToolOutput, office_tools::Error> {
        use office_tools::{Format, Operation, Renderer, Request};
        let request = tool.parse(arguments)?;
        let runtime = self.office.as_ref().ok_or_else(unavailable)?;
        let render = match &request {
            Request::Render(request) => Some(request),
            _ => None,
        };
        let renderer = render.map(|options| {
            options.renderer.unwrap_or_else(|| {
                if request.extension() == "pdf" && runtime.poppler.is_some() {
                    Renderer::Poppler
                } else {
                    Renderer::Libreoffice
                }
            })
        });
        let engine_missing = if renderer == Some(Renderer::Poppler) {
            runtime.poppler.is_none()
        } else {
            runtime.engine.is_none()
        };
        if engine_missing {
            return Err(unavailable());
        }
        if render.is_some() && !step.image_model {
            return Err(office_tools::Error::office(
                "MODEL_DOES_NOT_SUPPORT_IMAGES",
                "The selected model does not accept document images.",
            ));
        }
        if !self.native_plugins.enabled(NativePlugin::Files) {
            return Err(input_unavailable());
        }
        let _admission = runtime.admit(cancel).await?;
        let config = driver
            .settings
            .as_ref()
            .expect("Office tools have compiled settings")
            .office_tools();
        let media = self.attachment_config();
        let limits = office_engine::Limits {
            max_input_bytes: runtime.config.max_input_bytes,
            max_output_bytes: runtime.config.max_output_bytes as u64,
            max_images: config.max_images.min(media.max_images_per_message),
            max_image_pixels: config.max_image_pixels.min(media.max_image_pixels),
            max_image_dimension: config
                .max_image_dimension
                .min(media.max_image_dimension.into()) as u32,
            max_image_bytes: config
                .max_image_bytes
                .min(media.max_message_image_bytes as u64),
            max_image_resolution: runtime.config.max_image_resolution,
            timeout: Duration::from_millis(runtime.config.timeout_ms),
        };
        let cwd = self
            .session_cwd(step.session)
            .ok_or_else(input_unavailable)?;
        let profile = self.profile.clone();
        let original = PathBuf::from(request.input());
        let owner = self
            .subagents
            .tree_root(step.session)
            .unwrap_or_else(|| step.session.to_owned());
        let session = step.session.to_owned();
        let use_cwd = self.surface != Surface::Web;
        let lease = Arc::clone(&self.owner);
        let store = runtime.store.clone();
        let signal = cancel.clone();
        let provider_limits = runtime.config;
        let (stage, resolved) = tokio::task::spawn_blocking(move || {
            let _lease = lease;
            let root = fs_tools::session_root(&profile, &session, &cwd, use_cwd)
                .ok()
                .flatten()
                .ok_or_else(input_unavailable)?;
            let path = root.join(&original);
            let workspace = hydra_desktop_rust::files::WorkspaceFiles::open(root)
                .map_err(|_| input_unavailable())?;
            let stage = match store
                .stage_retained(&owner, &path, &signal)
                .map_err(storage_error)?
            {
                Some(stage) => stage,
                None => store
                    .stage(&owner, &workspace, &path, None, &signal)
                    .map_err(storage_error)?,
            };
            check_archive(stage.input_path(), provider_limits)?;
            let display = path.to_str().ok_or_else(input_unavailable)?.to_owned();
            Ok::<_, office_tools::Error>((stage, display))
        })
        .await
        .map_err(|_| conversion_failed())??;
        let limits = office_engine::Limits {
            max_input_bytes: stage.source_bytes().max(1) as usize,
            ..limits
        };

        let output = if let (Some(options), Some(Renderer::Poppler)) = (render, renderer) {
            runtime
                .poppler
                .as_ref()
                .expect("the selected renderer is configured")
                .render(
                    stage.directory(),
                    stage.input_path(),
                    options,
                    limits,
                    cancel,
                )
                .await
        } else {
            runtime
                .engine
                .as_ref()
                .expect("the selected engine is configured")
                .run(
                    stage.directory(),
                    stage.input_path(),
                    &request,
                    limits,
                    cancel,
                )
                .await
        }
        .map_err(|error| office_tools::Error::office(failure_code(error.code), error.message))?;
        let profile = self.profile.clone();
        let lease = Arc::clone(&self.owner);
        let store = runtime.store.clone();
        let signal = cancel.clone();
        tokio::task::spawn_blocking(move || {
            let _lease = lease;
            if *signal.borrow() {
                return Err(canceled());
            }
            match output {
                office_engine::Output::File {
                    file,
                    missing_fonts,
                    page_count,
                } => {
                    let operation = request.operation();
                    let format = match request {
                        Request::Convert(options) => options.format,
                        Request::Recalculate(options) => options.format,
                        _ => return Err(conversion_failed()),
                    };
                    let bytes = if format == Format::Pdf {
                        stage.read_pdf(&file, limits.max_output_bytes as usize, &signal)
                    } else {
                        stage.read_output(&file, limits.max_output_bytes as usize, &signal)
                    }
                    .map_err(storage_error)?;
                    let stem = Path::new(&resolved)
                        .file_stem()
                        .and_then(|stem| stem.to_str())
                        .ok_or_else(input_unavailable)?;
                    let name = format!("{stem}.{}", format.as_str());
                    let saved = store
                        .publish(stage.owner(), &name, &bytes, &signal)
                        .map_err(storage_error)?;
                    let result = office_tools::FileValue {
                        operation,
                        path: resolved,
                        file: saved.path.to_string_lossy().into_owned(),
                        format,
                        bytes: saved.bytes,
                        page_count,
                        missing_fonts,
                    };
                    Ok(ToolOutput {
                        content: json!([{"type":"text","text":result.text()}]),
                        value: json!(result),
                    })
                }
                office_engine::Output::Render {
                    images,
                    page_count,
                    dpi,
                    missing_fonts,
                } => {
                    let saved = render_images(&profile, images, media, &signal)?;
                    let result = office_tools::RenderValue {
                        operation: Operation::Render,
                        path: resolved,
                        page_count,
                        dpi,
                        images: saved,
                        missing_fonts,
                        renderer: renderer.expect("a render has a selected backend"),
                    };
                    Ok(ToolOutput {
                        content: json!(result.content()),
                        value: json!(result),
                    })
                }
            }
        })
        .await
        .map_err(|_| conversion_failed())?
    }
}

fn render_images(
    profile: &Path,
    images: Vec<office_engine::Image>,
    config: request_image::Config,
    cancel: &watch::Receiver<bool>,
) -> Result<Vec<office_tools::RenderedImage>, office_tools::Error> {
    let mut staged = Vec::with_capacity(images.len());
    let mut total = 0_usize;
    for image in images {
        if *cancel.borrow() {
            return Err(canceled());
        }
        total = total.saturating_add(image.png.len());
        if image.png.len() > config.max_image_bytes || total > config.max_message_image_bytes {
            return Err(engine_error("output-too-large"));
        }
        let (reference, objects) =
            attachments::stage_image_bytes(image.png, attachments::Mime::Png, None, config)
                .map_err(|_| engine_error("invalid-output"))?;
        let mut image_ref: office_tools::RenderedImage =
            serde_json::from_value(json!(reference)).map_err(|_| conversion_failed())?;
        let (width, height) = image_ref
            .original_dimensions
            .as_ref()
            .map_or((image_ref.width, image_ref.height), |size| {
                (size.width, size.height)
            });
        if (width, height) != (image.width, image.height) {
            return Err(engine_error("invalid-output"));
        }
        image_ref.page = image.page;
        image_ref.sheet = image.sheet;
        image_ref.range = image.range;
        staged.push((image_ref, objects));
    }
    if *cancel.borrow() {
        return Err(canceled());
    }
    staged
        .into_iter()
        .map(|(reference, objects)| {
            objects.publish(profile).map_err(|_| conversion_failed())?;
            Ok(reference)
        })
        .collect()
}

fn unavailable() -> office_tools::Error {
    office_tools::Error::office(
        "OFFICE_UNAVAILABLE",
        "The document converter is unavailable.",
    )
}

fn input_unavailable() -> office_tools::Error {
    office_tools::Error::office(
        "OFFICE_INVALID_DOCUMENT",
        "The source is not a readable file in this conversation's workspace.",
    )
}

fn canceled() -> office_tools::Error {
    office_tools::Error::office("OFFICE_CONVERSION_FAILED", "Document operation canceled.")
}

fn conversion_failed() -> office_tools::Error {
    office_tools::Error::office(
        "OFFICE_CONVERSION_FAILED",
        "The document converter could not complete the operation.",
    )
}

fn storage_error(error: office_storage::Error) -> office_tools::Error {
    office_tools::Error::office(failure_code(error.code), error.message)
}

fn check_archive(path: &Path, limits: office_config::Config) -> Result<(), office_tools::Error> {
    if !matches!(
        path.extension().and_then(|value| value.to_str()),
        Some("docx" | "pptx" | "xlsx" | "odt" | "odp" | "ods")
    ) {
        return Ok(());
    }
    let file = std::fs::File::open(path).map_err(|_| input_unavailable())?;
    let mut archive = zip::ZipArchive::new(file).map_err(|_| engine_error("invalid-document"))?;
    if archive.len() > limits.max_archive_entries {
        return Err(engine_error("input-too-large"));
    }
    let mut uncompressed = 0_u64;
    for index in 0..archive.len() {
        let entry = archive
            .by_index_raw(index)
            .map_err(|_| engine_error("invalid-document"))?;
        uncompressed = uncompressed.saturating_add(entry.size());
        if uncompressed > limits.max_uncompressed_bytes {
            return Err(engine_error("input-too-large"));
        }
    }
    Ok(())
}

fn engine_error(code: &str) -> office_tools::Error {
    let message = match code {
        "unavailable" => "The requested document renderer is unavailable.",
        "timeout" => "The document converter exceeded its deadline.",
        "invalid-document" => "The converter could not open the source document.",
        "invalid-request" => "The converter rejected the selected pages, sheet, range or format.",
        "invalid-output" => "The converter produced an incomplete or unreadable output.",
        "unsupported-format" => "The converter does not support the requested document format.",
        "input-too-large" => "The document exceeds its input limit.",
        "output-too-large" => "The output exceeds its limit. Select fewer pages, a smaller range or a lower resolution.",
        "source-changed" => "The source document changed. Retry with its current version.",
        "cancelled" => return canceled(),
        _ => return conversion_failed(),
    };
    office_tools::Error::office(failure_code(code), message)
}

fn failure_code(code: &str) -> &'static str {
    match code {
        "unavailable" => "OFFICE_UNAVAILABLE",
        "busy" => "OFFICE_BUSY",
        "input-too-large" => "OFFICE_INPUT_TOO_LARGE",
        "output-too-large" => "OFFICE_OUTPUT_TOO_LARGE",
        "invalid-document" => "OFFICE_INVALID_DOCUMENT",
        "unsupported-format" => "OFFICE_UNSUPPORTED_FORMAT",
        "invalid-request" => "OFFICE_INVALID_REQUEST",
        "invalid-output" => "OFFICE_INVALID_OUTPUT",
        "timeout" => "OFFICE_TIMEOUT",
        "source-changed" => "OFFICE_SOURCE_CHANGED",
        _ => "OFFICE_CONVERSION_FAILED",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn office_archive_limits_use_the_declared_expanded_size() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("sample.docx");
        let mut archive = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
        archive
            .start_file(
                "word/document.xml",
                zip::write::SimpleFileOptions::default(),
            )
            .unwrap();
        archive.write_all(b"<document/>").unwrap();
        archive.finish().unwrap();
        assert!(check_archive(&path, office_config::Config::default()).is_ok());
        let limits = office_config::Config {
            max_uncompressed_bytes: 4,
            ..office_config::Config::default()
        };
        assert_eq!(
            check_archive(&path, limits).err().unwrap().code,
            "OFFICE_INPUT_TOO_LARGE"
        );
    }
}
