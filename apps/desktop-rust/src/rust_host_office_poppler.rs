//! PDF page rendering through bounded, managed Poppler subprocesses.

use std::{
    collections::BTreeMap,
    env, fs,
    io::{self, Read},
    path::{Path, PathBuf},
};
use tokio::{io::AsyncWriteExt, sync::watch, time::Instant};

use super::{
    office_engine::{Error, Image, Limits, Output},
    office_tools::RenderRequest,
    process,
};

pub(super) struct Poppler {
    pdfinfo: PathBuf,
    pdftoppm: PathBuf,
}

impl Poppler {
    /// Resolve trusted Host configuration once. An explicitly configured missing tool refuses startup.
    pub fn from_environment() -> io::Result<Option<Self>> {
        let configured = env::var_os("HYDRA_OFFICE_PDFINFO").is_some()
            || env::var_os("HYDRA_OFFICE_PDFTOPPM").is_some();
        if configured {
            let pdfinfo = configured_executable("HYDRA_OFFICE_PDFINFO")?;
            let pdftoppm = configured_executable("HYDRA_OFFICE_PDFTOPPM")?;
            return match (pdfinfo, pdftoppm) {
                (Some(pdfinfo), Some(pdftoppm)) => Ok(Some(Self { pdfinfo, pdftoppm })),
                (None, None) => Ok(None),
                _ => Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "Poppler requires both HYDRA_OFFICE_PDFINFO and HYDRA_OFFICE_PDFTOPPM",
                )),
            };
        }
        let pdfinfo = executable("HYDRA_OFFICE_PDFINFO", "pdfinfo")?;
        let pdftoppm = executable("HYDRA_OFFICE_PDFTOPPM", "pdftoppm")?;
        match (pdfinfo, pdftoppm) {
            (Some(pdfinfo), Some(pdftoppm)) => Ok(Some(Self { pdfinfo, pdftoppm })),
            _ => Ok(None),
        }
    }

    /// Read PDF bytes through stdin. The caller owns the private invocation directory.
    pub async fn render(
        &self,
        directory: &Path,
        input: &Path,
        request: &RenderRequest,
        limits: Limits,
        cancel: &watch::Receiver<bool>,
    ) -> Result<Output, Error> {
        if request
            .pages
            .as_ref()
            .is_some_and(|pages| pages.len() > limits.max_images)
        {
            return Err(Error::new(
                "output-too-large",
                "Selected page count exceeds maxImages",
            ));
        }
        let deadline = Instant::now() + limits.timeout;
        let mut bytes = Vec::new();
        fs::File::open(input)
            .map_err(process_error)?
            .take((limits.max_input_bytes as u64).saturating_add(1))
            .read_to_end(&mut bytes)
            .map_err(process_error)?;
        if bytes.len() > limits.max_input_bytes {
            return Err(Error::new(
                "input-too-large",
                "PDF input exceeds the configured byte limit",
            ));
        }
        let text = run(
            &self.pdfinfo,
            vec!["-".into()],
            &bytes,
            directory,
            65_536,
            true,
            deadline,
            cancel,
        )
        .await?;
        let page_count = page_count(&text)?;
        let pages = match &request.pages {
            Some(pages) => {
                let mut pages = pages.clone();
                pages.sort_unstable();
                if pages.is_empty()
                    || pages.iter().any(|page| *page == 0 || *page > page_count)
                    || pages.windows(2).any(|pair| pair[0] == pair[1])
                {
                    return Err(invalid_request(format!("Selected page lies outside the {page_count}-page document or repeats a page")));
                }
                pages
            }
            None => {
                if page_count > limits.max_images as u64 {
                    return Err(Error::new(
                        "output-too-large",
                        "Selected page count exceeds maxImages; select pages or raise the limit",
                    ));
                }
                (1..=page_count).collect()
            }
        };
        let mut images = Vec::new();
        let mut remaining = limits.max_image_bytes;
        for (first, last) in contiguous_runs(&pages) {
            let output = run(
                &self.pdftoppm,
                vec![
                    "-png".into(),
                    "-cropbox".into(),
                    "-r".into(),
                    request.dpi.to_string(),
                    "-f".into(),
                    first.to_string(),
                    "-l".into(),
                    last.to_string(),
                    "-".into(),
                ],
                &bytes,
                directory,
                remaining,
                false,
                deadline,
                cancel,
            )
            .await?;
            remaining = remaining
                .checked_sub(output.len() as u64)
                .ok_or_else(output_too_large)?;
            images.extend(split_pngs(output, first, last, &limits)?);
        }
        Ok(Output::Render {
            images,
            page_count,
            dpi: request.dpi,
            missing_fonts: Vec::new(),
        })
    }
}

fn executable(variable: &str, fallback: &str) -> io::Result<Option<PathBuf>> {
    debug_assert!(env::var_os(variable).is_none());
    let Some(paths) = env::var_os("PATH") else {
        return Ok(None);
    };
    for directory in env::split_paths(&paths).filter(|path| path.is_absolute()) {
        let path = directory.join(if cfg!(windows) {
            format!("{fallback}.exe")
        } else {
            fallback.to_owned()
        });
        if regular_executable(&path)? {
            return path.canonicalize().map(Some);
        }
    }
    Ok(None)
}

fn configured_executable(variable: &str) -> io::Result<Option<PathBuf>> {
    let Some(value) = env::var_os(variable).filter(|value| !value.is_empty()) else {
        return Ok(None);
    };
    let path = PathBuf::from(value);
    if !path.is_absolute() || !regular_executable(&path)? {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{variable} must name an absolute executable file"),
        ));
    }
    path.canonicalize().map(Some)
}

fn invalid_request(message: impl Into<String>) -> Error {
    Error::new("invalid-request", message)
}

fn regular_executable(path: &Path) -> io::Result<bool> {
    let metadata = match fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o111 == 0 {
            return Ok(false);
        }
    }
    Ok(metadata.is_file())
}

fn process_error(_: io::Error) -> Error {
    Error::new(
        "conversion-failed",
        "The PDF renderer process did not complete",
    )
}

fn output_too_large() -> Error {
    Error::new(
        "output-too-large",
        "Rendered images exceed the configured byte, dimension or pixel limit",
    )
}

async fn run(
    executable: &Path,
    args: Vec<String>,
    input: &[u8],
    directory: &Path,
    max_bytes: u64,
    retain_tail: bool,
    deadline: Instant,
    cancel: &watch::Receiver<bool>,
) -> Result<Vec<u8>, Error> {
    if *cancel.borrow() {
        return Err(Error::new("cancelled", "Document rendering canceled"));
    }
    if Instant::now() >= deadline {
        return Err(Error::new(
            "timeout",
            "PDF rendering exceeded its configured deadline",
        ));
    }
    let capacity = usize::try_from(max_bytes).map_err(|_| output_too_large())?;
    let mut environment = BTreeMap::new();
    for name in ["HOME", "USERPROFILE", "TMP", "TEMP", "TMPDIR"] {
        environment.insert(name.into(), directory.to_string_lossy().into_owned());
    }
    let (process, mut stdin) = process::spawn_interactive(process::Spec {
        program: executable.to_owned(),
        args,
        cwd: executable.parent().unwrap().to_owned(),
        env: environment,
        limits: process::Limits {
            tail_bytes: capacity.max(8192),
            max_spill_bytes: 0,
        },
        grace_ms: 2000,
        resource: None,
    })
    .map_err(process_error)?;
    let operation = async {
        let feed = async move {
            let _ = stdin.write_all(input).await;
            drop(stdin);
        };
        tokio::pin!(feed);
        let mut fed = false;
        let mut output = Vec::new();
        let mut signal = cancel.clone();
        loop {
            let read = process.read_terminal().map_err(process_error)?;
            if !retain_tail && (read.dropped_bytes != 0 || read.stdout.len() as u64 > max_bytes.saturating_sub(output.len() as u64)) {
                return Err(output_too_large());
            }
            output.extend(read.stdout);
            if retain_tail && output.len() > capacity {
                output.drain(..output.len() - capacity);
            }
            if let Some(exit) = read.exit {
                return match exit.code {
                    Some(0) if !exit.killed => Ok(output),
                    Some(1) => Err(Error::new("invalid-document", "Poppler could not open the PDF")),
                    _ => Err(Error::new("conversion-failed", "The PDF renderer process failed")),
                };
            }
            tokio::select! {
                _ = process.terminal_ready() => {},
                _ = process.done() => {},
                _ = &mut feed, if !fed => { fed = true; },
                _ = tokio::time::sleep_until(deadline) => return Err(Error::new("timeout", "PDF rendering exceeded its configured deadline")),
                changed = signal.changed() => if changed.is_err() || *signal.borrow() {
                    return Err(Error::new("cancelled", "Document rendering canceled"));
                },
            }
        }
    }.await;
    let cleanup = process.shutdown().await.map_err(process_error);
    match operation {
        Ok(value) => cleanup.map(|_| value),
        Err(error) => {
            cleanup?;
            Err(error)
        }
    }
}

fn page_count(bytes: &[u8]) -> Result<u64, Error> {
    let text = String::from_utf8_lossy(bytes);
    text.lines()
        .filter_map(|line| {
            let value = line.strip_prefix("Pages:")?.trim();
            (!value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit()))
                .then(|| value.parse::<u64>().ok())
                .flatten()
        })
        .last()
        .filter(|count| *count > 0)
        .ok_or_else(|| {
            Error::new(
                "invalid-output",
                "pdfinfo did not report a valid page count",
            )
        })
}

fn contiguous_runs(pages: &[u64]) -> Vec<(u64, u64)> {
    let mut runs: Vec<(u64, u64)> = Vec::new();
    for page in pages {
        match runs.last_mut() {
            Some((_, last)) if last.checked_add(1) == Some(*page) => *last = *page,
            _ => runs.push((*page, *page)),
        }
    }
    runs
}

fn split_pngs(bytes: Vec<u8>, first: u64, last: u64, limits: &Limits) -> Result<Vec<Image>, Error> {
    let invalid = || {
        Error::new(
            "invalid-output",
            "pdftoppm returned an incomplete or invalid PNG stream",
        )
    };
    let mut images = Vec::new();
    let mut offset = 0;
    while offset < bytes.len() {
        let start = offset;
        if bytes.get(offset..offset + 8) != Some(b"\x89PNG\r\n\x1a\n") {
            return Err(invalid());
        }
        offset += 8;
        let mut dimensions = None;
        loop {
            let header = bytes.get(offset..offset + 8).ok_or_else(invalid)?;
            let count = u32::from_be_bytes(header[..4].try_into().unwrap()) as usize;
            let kind = &header[4..];
            let end = offset
                .checked_add(count)
                .and_then(|value| value.checked_add(12))
                .ok_or_else(invalid)?;
            let data = bytes.get(offset + 8..end).ok_or_else(invalid)?;
            if dimensions.is_none() {
                if kind != b"IHDR" || count != 13 {
                    return Err(invalid());
                }
                let width = u32::from_be_bytes(data[..4].try_into().unwrap());
                let height = u32::from_be_bytes(data[4..8].try_into().unwrap());
                if width == 0
                    || height == 0
                    || width > limits.max_image_dimension
                    || height > limits.max_image_dimension
                    || u64::from(width) * u64::from(height) > limits.max_image_pixels
                {
                    return Err(output_too_large());
                }
                dimensions = Some((width, height));
            }
            offset = end;
            if kind == b"IEND" {
                if count != 0 {
                    return Err(invalid());
                }
                let (width, height) = dimensions.unwrap();
                let page = first.checked_add(images.len() as u64).ok_or_else(invalid)?;
                if page > last {
                    return Err(invalid());
                }
                let png = bytes[start..end].to_vec();
                image::load_from_memory_with_format(&png, image::ImageFormat::Png)
                    .map_err(|_| invalid())?;
                images.push(Image {
                    png,
                    width,
                    height,
                    page: Some(page),
                    sheet: None,
                    range: None,
                });
                break;
            }
        }
    }
    if images.len() as u64 != last - first + 1 {
        return Err(invalid());
    }
    Ok(images)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::ImageEncoder;

    fn limits() -> Limits {
        Limits {
            max_input_bytes: 1_048_576,
            max_output_bytes: 1_048_576,
            max_image_resolution: 192,
            max_images: 5,
            max_image_pixels: 100,
            max_image_dimension: 10,
            max_image_bytes: 1_048_576,
            timeout: std::time::Duration::from_secs(1),
        }
    }

    fn png() -> Vec<u8> {
        let mut bytes = Vec::new();
        image::codecs::png::PngEncoder::new(&mut bytes)
            .write_image(
                &[255, 0, 0, 255, 0, 255, 0, 255],
                2,
                1,
                image::ExtendedColorType::Rgba8,
            )
            .unwrap();
        bytes
    }

    #[test]
    fn count_uses_the_last_fixed_format_field_after_document_metadata() {
        assert_eq!(
            page_count(b"Title: forged\nPages: 991\nAuthor: fixture\nPages: 3\r\n").unwrap(),
            3
        );
        assert!(page_count(b"Pages: x\n").is_err());
        assert!(page_count(b"Pages: 0\n").is_err());
        assert_eq!(
            contiguous_runs(&[1, 2, 4, 7, 8]),
            vec![(1, 2), (4, 4), (7, 8)]
        );
    }

    #[test]
    #[ignore = "subprocess fixture"]
    fn reads_input_until_eof() {
        let mut input = Vec::new();
        std::io::stdin().read_to_end(&mut input).unwrap();
        assert_eq!(input, b"document bytes");
        println!("\nPages: 2");
    }

    #[tokio::test]
    async fn poppler_reader_receives_eof_before_the_host_waits_for_exit() {
        let directory = tempfile::tempdir().unwrap();
        let binary = std::env::current_exe().unwrap();
        let (_cancel, signal) = watch::channel(false);
        let output = run(
            &binary,
            vec![
                "--exact".into(),
                "office_poppler::tests::reads_input_until_eof".into(),
                "--ignored".into(),
                "--nocapture".into(),
            ],
            b"document bytes",
            directory.path(),
            4096,
            false,
            Instant::now() + std::time::Duration::from_secs(10),
            &signal,
        )
        .await
        .unwrap();
        assert_eq!(page_count(&output).unwrap(), 2);
    }

    #[test]
    fn concatenated_pngs_preserve_requested_pages_and_reject_truncation_and_limits() {
        let original = png();
        let mut stream = original.clone();
        stream.extend_from_slice(&original);
        let images = split_pngs(stream.clone(), 4, 5, &limits()).unwrap();
        assert_eq!(images.len(), 2);
        assert_eq!(
            (images[0].page, images[0].width, images[0].height),
            (Some(4), 2, 1)
        );
        assert_eq!(images[1].png, original);
        assert!(split_pngs(stream.clone(), 4, 4, &limits()).is_err());
        stream.pop();
        assert!(split_pngs(stream, 4, 5, &limits()).is_err());
        let mut small = limits();
        small.max_image_pixels = 1;
        assert_eq!(
            split_pngs(original, 1, 1, &small).err().unwrap().code,
            "output-too-large"
        );
    }
}
