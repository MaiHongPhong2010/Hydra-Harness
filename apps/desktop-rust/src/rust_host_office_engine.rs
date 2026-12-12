//! Execute the native Office worker with bounded protocol output and managed process ownership.

use image::ImageEncoder;
use serde_json::Value;
use std::{
    collections::BTreeMap,
    env, fs, io,
    path::{Component, Path, PathBuf},
    time::Duration,
};
use tokio::{io::AsyncWriteExt, process::ChildStdin, sync::watch};

use super::{office_tools, process};

#[path = "rust_host_office_geometry.rs"]
mod geometry;

const MAX_PROTOCOL_BYTES: usize = 40 * 1024 * 1024;

#[derive(Clone, Copy)]
pub(super) struct Limits {
    pub max_input_bytes: usize,
    pub max_output_bytes: u64,
    pub max_image_resolution: u32,
    pub max_images: usize,
    pub max_image_pixels: u64,
    pub max_image_dimension: u32,
    pub max_image_bytes: u64,
    pub timeout: Duration,
}

pub(super) struct Engine {
    executable: PathBuf,
    program: PathBuf,
}

#[derive(Debug)]
pub(super) struct Error {
    pub code: &'static str,
    pub message: String,
}

impl Error {
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
    pub fn large() -> Self {
        Self::new(
            "output-too-large",
            "The selected document pages exceed the configured output limits",
        )
    }
    fn protocol() -> Self {
        Self::new(
            "conversion-failed",
            "The Office engine returned an invalid response",
        )
    }
    fn io(_: io::Error) -> Self {
        Self::new(
            "conversion-failed",
            "The Office operation could not complete",
        )
    }
}

pub(super) enum Output {
    File {
        file: PathBuf,
        missing_fonts: Vec<String>,
        page_count: Option<u64>,
    },
    Render {
        images: Vec<Image>,
        page_count: u64,
        dpi: u32,
        missing_fonts: Vec<String>,
    },
}

pub(super) struct Image {
    pub png: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub page: Option<u64>,
    pub sheet: Option<String>,
    pub range: Option<String>,
}

impl Engine {
    /// Deployment-owned package root. Unset or empty leaves the provider unavailable.
    pub fn from_environment() -> io::Result<Option<Self>> {
        env::var_os("HYDRA_OFFICE_ENGINE_ROOT")
            .filter(|value| !value.is_empty())
            .map(|path| Self::open(PathBuf::from(path)))
            .transpose()
    }

    pub fn open(root: PathBuf) -> io::Result<Self> {
        if !root.is_absolute() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "HYDRA_OFFICE_ENGINE_ROOT must be absolute",
            ));
        }
        let metadata = fs::metadata(root.join("prebuilds.json"))?;
        if metadata.len() > 2 * 1024 * 1024 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Office engine manifest is too large",
            ));
        }
        let manifest: Value = serde_json::from_slice(&fs::read(root.join("prebuilds.json"))?)
            .map_err(|_| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "Office engine manifest is invalid",
                )
            })?;
        let platform = match env::consts::OS {
            "windows" => "win32",
            "macos" => "darwin",
            other => other,
        };
        let arch = match env::consts::ARCH {
            "x86_64" => "x64",
            "aarch64" => "arm64",
            other => other,
        };
        let target = format!(
            "{platform}-{arch}{}",
            if cfg!(target_os = "linux") {
                "-glibc"
            } else {
                ""
            }
        );
        if manifest["schemaVersion"] != 1
            || manifest["status"] != "built"
            || manifest["platform"] != target
            || manifest["version"] != "0.2.4"
            || manifest["engine"]["kind"] != "native"
            || cfg!(all(target_os = "linux", not(target_env = "gnu")))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Office engine does not match the running Host",
            ));
        }
        let asset = |name: &str| -> io::Result<PathBuf> {
            let path = manifest["engine"][name]
                .as_str()
                .map(Path::new)
                .filter(|path| {
                    !path.as_os_str().is_empty()
                        && path
                            .components()
                            .all(|part| matches!(part, Component::Normal(_)))
                })
                .ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "Office engine asset path is invalid",
                    )
                })?;
            Ok(root.join(path))
        };
        let executable = asset("executable")?;
        let program = asset("programDirectory")?;
        if !fs::metadata(&executable)?.is_file() || !fs::metadata(&program)?.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Office engine package is incomplete",
            ));
        }
        Ok(Self {
            executable,
            program,
        })
    }

    /// Process completion and every failure await tree reaping before the invocation can release its files.
    pub async fn run(
        &self,
        directory: &Path,
        input: &Path,
        request: &office_tools::Request,
        limits: Limits,
        cancel: &watch::Receiver<bool>,
    ) -> Result<Output, Error> {
        if *cancel.borrow() {
            return Err(Error::new("cancelled", "Office operation canceled"));
        }
        if !directory.is_absolute()
            || !input.is_absolute()
            || limits.max_input_bytes == 0
            || limits.max_output_bytes == 0
            || limits.max_image_resolution == 0
            || limits.max_images == 0
            || limits.max_image_pixels == 0
            || limits.max_image_pixels > 16_777_216
            || limits.max_image_dimension == 0
            || limits.max_image_bytes == 0
            || limits.timeout.is_zero()
        {
            return Err(Error::new(
                "unavailable",
                "Office operation limits are invalid",
            ));
        }
        if matches!(request, office_tools::Request::Render(render) if render.renderer == Some(office_tools::Renderer::Poppler))
        {
            return Err(Error::new("unavailable", "The requested Poppler renderer is unavailable. Omit renderer or choose libreoffice."));
        }
        let files = hydra_desktop_rust::files::WorkspaceFiles::open(directory.to_path_buf())
            .map_err(Error::io)?;
        let source = files
            .snapshot(input, limits.max_input_bytes)
            .map_err(Error::io)?
            .ok_or_else(|| {
                Error::new("source-changed", "The staged Office source is unavailable")
            })?;
        if source.bytes.is_empty() {
            return Err(Error::new("invalid-document", "The document is empty"));
        }
        let profile = directory.join("native-profile");
        let scratch = directory.join("native-tiles");
        fs::create_dir(&profile).map_err(Error::io)?;
        fs::create_dir(&scratch).map_err(Error::io)?;
        prepare_profile(&profile).map_err(Error::io)?;
        let mut args = vec![
            "--program-directory".into(),
            self.program.to_string_lossy().into_owned(),
            "--input-bytes".into(),
            source.bytes.len().to_string(),
            "--input-format".into(),
            request.extension().to_ascii_lowercase(),
            "--profile-directory".into(),
            profile.to_string_lossy().into_owned(),
            "--max-output-bytes".into(),
            limits.max_output_bytes.to_string(),
            "--max-image-resolution".into(),
            limits.max_image_resolution.to_string(),
        ];
        let relative_output = match request {
            office_tools::Request::Render(render) => {
                args.extend([
                    "--operation".into(),
                    "render-images".into(),
                    "--scratch-directory".into(),
                    scratch.to_string_lossy().into_owned(),
                ]);
                let last = args
                    .iter()
                    .position(|arg| arg == "--max-image-resolution")
                    .unwrap()
                    + 1;
                args[last] = render.dpi.to_string();
                None
            }
            office_tools::Request::Convert(convert) => {
                let name = PathBuf::from(format!("result.{}", convert.format.as_str()));
                args.extend([
                    "--format".into(),
                    convert.format.as_str().into(),
                    "--output-path".into(),
                    directory.join(&name).to_string_lossy().into_owned(),
                ]);
                if let Some(sheet) = &convert.sheet {
                    args.extend(["--sheet".into(), sheet.clone()]);
                }
                Some(name)
            }
            office_tools::Request::Recalculate(recalculate) => {
                let name = PathBuf::from(format!("result.{}", recalculate.format.as_str()));
                args.extend([
                    "--format".into(),
                    recalculate.format.as_str().into(),
                    "--output-path".into(),
                    directory.join(&name).to_string_lossy().into_owned(),
                    "--recalculate".into(),
                    "true".into(),
                ]);
                Some(name)
            }
        };
        let spec = process::Spec {
            program: self.executable.clone(),
            args,
            cwd: directory.to_path_buf(),
            env: environment(&profile, &self.program),
            limits: process::Limits {
                tail_bytes: MAX_PROTOCOL_BYTES,
                max_spill_bytes: 0,
            },
            grace_ms: 2000,
            resource: None,
        };
        let (process, mut stdin) = process::spawn_interactive(spec).map_err(Error::io)?;
        let operation = async {
            stdin.write_all(&source.bytes).await.map_err(Error::io)?;
            let mut protocol = Protocol::default();
            let value = response(&process, &mut protocol).await?;
            let output = match request {
                office_tools::Request::Render(render) => {
                    self.render(
                        directory,
                        &scratch,
                        render,
                        limits,
                        &process,
                        &mut stdin,
                        &mut protocol,
                        value,
                    )
                    .await?
                }
                _ => {
                    stdin.shutdown().await.map_err(Error::io)?;
                    let file = relative_output.expect("conversion output was selected");
                    let path = directory.join(&file);
                    let snapshot = files
                        .snapshot(
                            &path,
                            limits.max_output_bytes.min(usize::MAX as u64) as usize,
                        )
                        .map_err(Error::io)?
                        .ok_or_else(Error::protocol)?;
                    if snapshot.bytes.is_empty() {
                        return Err(Error::protocol());
                    }
                    Output::File {
                        file,
                        missing_fonts: fonts(&value)?,
                        page_count: value["pageCount"].as_u64(),
                    }
                }
            };
            let exit = process.done().await.map_err(Error::io)?;
            if exit.code != Some(0) || exit.killed {
                return Err(Error::new(
                    "conversion-failed",
                    "The Office engine did not finish successfully",
                ));
            }
            Ok(output)
        };
        let result = tokio::select! {
            result = tokio::time::timeout(limits.timeout, operation) => result.unwrap_or_else(|_| Err(Error::new("timeout", "Office operation exceeded its configured time limit"))),
            _ = canceled(cancel.clone()) => Err(Error::new("cancelled", "Office operation canceled")),
        };
        drop(stdin);
        let cleanup = process.shutdown().await.map_err(Error::io);
        match (result, cleanup) {
            (Ok(_), Ok(())) if *cancel.borrow() => {
                Err(Error::new("cancelled", "Office operation canceled"))
            }
            (Ok(output), Ok(())) => Ok(output),
            (Err(error), _) | (_, Err(error)) => Err(error),
        }
    }

    async fn render(
        &self,
        directory: &Path,
        scratch: &Path,
        request: &office_tools::RenderRequest,
        limits: Limits,
        process: &process::Process,
        stdin: &mut ChildStdin,
        protocol: &mut Protocol,
        ready: Value,
    ) -> Result<Output, Error> {
        if ready["kind"] != "ready" {
            return Err(Error::protocol());
        }
        let plan = geometry::plan(&ready, request, limits)?;
        let tile_mode = ready["tileMode"]
            .as_u64()
            .filter(|value| *value <= 1)
            .ok_or_else(Error::protocol)?;
        let pdf = ready["documentType"] == "pdf";
        let mut images = Vec::new();
        let mut total = 0u64;
        let files = hydra_desktop_rust::files::WorkspaceFiles::open(directory.to_path_buf())
            .map_err(Error::io)?;
        for region in plan.regions {
            let (width, height) = geometry::dimensions(&region, request.dpi, limits)?;
            let index = images.len() + 1;
            let command = format!(
                "P {index} {} {width} {height} {} {} {} {}\n",
                region.part,
                region.x.round() as i32,
                region.y.round() as i32,
                region.width.round().max(1.0) as i32,
                region.height.round().max(1.0) as i32
            );
            stdin
                .write_all(command.as_bytes())
                .await
                .map_err(Error::io)?;
            let painted = response(process, protocol).await?;
            let tile = scratch.join(format!("tile-{index}.rgba"));
            if painted["kind"] != "paint"
                || painted["index"] != index
                || painted["width"] != width
                || painted["height"] != height
                || painted["path"]
                    .as_str()
                    .is_none_or(|path| Path::new(path) != tile)
            {
                return Err(Error::protocol());
            }
            let bytes = width as usize * height as usize * 4;
            let mut raw = files
                .snapshot(&tile, bytes)
                .map_err(Error::io)?
                .ok_or_else(Error::protocol)?
                .bytes;
            if raw.len() != bytes {
                return Err(Error::protocol());
            }
            normalize_pixels(&mut raw, tile_mode, pdf, width, height, region.rtl)?;
            let mut png = Vec::new();
            image::codecs::png::PngEncoder::new(&mut png)
                .write_image(&raw, width, height, image::ExtendedColorType::Rgba8)
                .map_err(|_| Error::protocol())?;
            total = total
                .checked_add(png.len() as u64)
                .ok_or_else(Error::large)?;
            if total > limits.max_image_bytes || total > limits.max_output_bytes {
                return Err(Error::large());
            }
            images.push(Image {
                png,
                width,
                height,
                page: region.page,
                sheet: region.sheet,
                range: region.range,
            });
        }
        stdin.write_all(b"DONE\n").await.map_err(Error::io)?;
        stdin.shutdown().await.map_err(Error::io)?;
        if response(process, protocol).await?["kind"] != "done" {
            return Err(Error::protocol());
        }
        Ok(Output::Render {
            images,
            page_count: plan.count,
            dpi: request.dpi,
            missing_fonts: fonts(&ready)?,
        })
    }
}

fn prepare_profile(profile: &Path) -> io::Result<()> {
    fs::create_dir(profile.join("user"))?;
    fs::write(profile.join("user/registrymodifications.xcu"), b"<?xml version=\"1.0\" encoding=\"UTF-8\"?><oor:items xmlns:oor=\"http://openoffice.org/2001/registry\"><item oor:path=\"/org.openoffice.Office.Calc/Input\"><prop oor:name=\"WarnActiveSheet\" oor:op=\"fuse\"><value>false</value></prop></item></oor:items>\n")
}

fn environment(profile: &Path, program: &Path) -> BTreeMap<String, String> {
    let path = profile.to_string_lossy().into_owned();
    let mut values = env::vars_os()
        .filter_map(|(key, _)| key.into_string().ok().map(|key| (key, String::new())))
        .collect::<BTreeMap<_, _>>();
    for key in [
        "SystemRoot",
        "WINDIR",
        "COMSPEC",
        "PATHEXT",
        "LANG",
        "LC_ALL",
        "LC_CTYPE",
        "TZ",
    ] {
        if let Ok(value) = env::var(key) {
            values.insert(key.into(), value);
        }
    }
    values.extend(BTreeMap::from([
        ("HOME".into(), path.clone()),
        ("USERPROFILE".into(), path.clone()),
        ("TEMP".into(), path.clone()),
        ("TMP".into(), path.clone()),
        ("TMPDIR".into(), path),
        ("SAL_DISABLE_PRINTERLIST".into(), "1".into()),
        ("SAL_DISABLE_DEFAULTPRINTER".into(), "1".into()),
        ("SAL_USE_VCLPLUGIN".into(), "svp".into()),
    ]));
    #[cfg(target_os = "linux")]
    values.insert(
        "LD_LIBRARY_PATH".into(),
        program.to_string_lossy().into_owned(),
    );
    #[cfg(not(target_os = "linux"))]
    let _ = program;
    if let Some(system) = env::var_os("SystemRoot") {
        values.insert(
            "PATH".into(),
            PathBuf::from(system)
                .join("System32")
                .to_string_lossy()
                .into_owned(),
        );
    } else {
        values.insert("PATH".into(), "/usr/bin:/bin".into());
    }
    values
}

async fn canceled(mut cancel: watch::Receiver<bool>) {
    loop {
        if *cancel.borrow() || cancel.changed().await.is_err() {
            return;
        }
    }
}

#[derive(Default)]
struct Protocol {
    pending: Vec<u8>,
    stderr_bytes: usize,
}

async fn response(process: &process::Process, protocol: &mut Protocol) -> Result<Value, Error> {
    loop {
        if let Some(newline) = protocol.pending.iter().position(|byte| *byte == b'\n') {
            let line = protocol.pending.drain(..=newline).collect::<Vec<_>>();
            let value: Value = serde_json::from_slice(&line).map_err(|_| Error::protocol())?;
            if value["ok"] != true {
                let code = match value["code"].as_str() {
                    Some("invalid-document") => "invalid-document",
                    Some("unsupported-format") => "unsupported-format",
                    Some("output-too-large") => "output-too-large",
                    Some("unavailable") => "unavailable",
                    Some("source-changed") => "source-changed",
                    _ => "conversion-failed",
                };
                return Err(Error::new(
                    code,
                    "The Office engine could not process the document",
                ));
            }
            return Ok(value);
        }
        let read = process.read_terminal().map_err(Error::io)?;
        protocol.stderr_bytes = protocol.stderr_bytes.saturating_add(read.stderr.len());
        if read.dropped_bytes > 0
            || protocol.pending.len().saturating_add(read.stdout.len()) > MAX_PROTOCOL_BYTES
            || protocol.stderr_bytes > MAX_PROTOCOL_BYTES
        {
            return Err(Error::new(
                "output-too-large",
                "The Office engine exceeded its protocol output limit",
            ));
        }
        protocol.pending.extend(read.stdout);
        if protocol.pending.contains(&b'\n') {
            continue;
        }
        if read.exit.is_some() {
            return Err(Error::protocol());
        }
        tokio::select! { _ = process.terminal_ready() => {}, _ = process.done() => {} }
    }
}

fn fonts(value: &Value) -> Result<Vec<String>, Error> {
    match value.get("missingFonts") {
        None => Ok(Vec::new()),
        Some(value) => value
            .as_array()
            .filter(|values| values.len() <= 10_000)
            .ok_or_else(Error::protocol)?
            .iter()
            .map(|value| {
                value
                    .as_str()
                    .filter(|text| text.len() <= 4096)
                    .map(str::to_owned)
                    .ok_or_else(Error::protocol)
            })
            .collect(),
    }
}

fn normalize_pixels(
    bytes: &mut [u8],
    tile_mode: u64,
    pdf: bool,
    width: u32,
    height: u32,
    rtl: bool,
) -> Result<(), Error> {
    if tile_mode > 1 || bytes.len() != width as usize * height as usize * 4 {
        return Err(Error::protocol());
    }
    if !pdf {
        for pixel in bytes.chunks_exact_mut(4) {
            if tile_mode == 1 {
                pixel.swap(0, 2);
            }
            let alpha = pixel[3] as f64;
            for channel in &mut pixel[..3] {
                *channel = if alpha == 0.0 {
                    0
                } else {
                    (*channel as f64 * 255.0 / alpha)
                        .round_ties_even()
                        .clamp(0.0, 255.0) as u8
                };
            }
        }
    }
    if rtl {
        for row in bytes.chunks_exact_mut(width as usize * 4) {
            for x in 0..width as usize / 2 {
                for channel in 0..4 {
                    row.swap(x * 4 + channel, (width as usize - 1 - x) * 4 + channel);
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn limits() -> Limits {
        Limits {
            max_input_bytes: 1024,
            max_output_bytes: 1024,
            max_image_resolution: 192,
            max_images: 20,
            max_image_pixels: 8_388_608,
            max_image_dimension: 8192,
            max_image_bytes: 33_554_432,
            timeout: Duration::from_secs(10),
        }
    }

    #[test]
    fn native_pixels_restore_straight_rgba_and_unmirror_rtl_sheets() {
        let mut pixels = vec![0, 0, 128, 128, 255, 0, 0, 255];
        normalize_pixels(&mut pixels, 1, false, 2, 1, true).unwrap();
        assert_eq!(pixels, [0, 0, 255, 255, 255, 0, 0, 128]);
        let mut pdf = [10, 20, 30, 80];
        normalize_pixels(&mut pdf, 0, true, 1, 1, false).unwrap();
        assert_eq!(pdf, [10, 20, 30, 80]);
    }

    #[test]
    fn writer_parity_placeholders_do_not_become_visible_pages() {
        let request = office_tools::Tool::Render
            .parse(r#"{"input":"report.docx","pages":[2],"dpi":96}"#)
            .unwrap();
        let office_tools::Request::Render(request) = request else {
            unreachable!()
        };
        let ready = serde_json::json!({"documentType":"text","writerRectangles":"0,0,12240,15840;0,15840,0,0;0,16000,12240,15840"});
        let plan = geometry::plan(&ready, &request, limits()).unwrap();
        assert_eq!(plan.count, 2);
        assert_eq!(plan.regions[0].page, Some(2));
        assert_eq!(plan.regions[0].y, 16000.0);
        assert_eq!(
            geometry::dimensions(&plan.regions[0], 96, limits()).unwrap(),
            (816, 1056)
        );
    }

    #[test]
    fn worksheet_ranges_use_geometry_and_split_before_native_allocation() {
        let request = office_tools::Tool::Render
            .parse(r#"{"input":"report.xlsx","sheet":"Summary","range":"B2:C3","dpi":96}"#)
            .unwrap();
        let office_tools::Request::Render(request) = request else {
            unreachable!()
        };
        let info = serde_json::json!({"name":"Summary","visible":1,"rtllayout":1,"lastcolumn":2,"lastrow":2});
        let dimensions = serde_json::json!({"columns":{"sizes":"960:16383","hidden":"0:16383","filtered":"0:16383"},
            "rows":{"sizes":"300:1048575","hidden":"0:1048575","filtered":"0:1048575"}});
        let ready = serde_json::json!({"documentType":"spreadsheet","sheets":[{"part":0,"info":info.to_string(),"geometry":dimensions.to_string()}]});
        let small = Limits {
            max_image_dimension: 64,
            ..limits()
        };
        let plan = geometry::plan(&ready, &request, small).unwrap();
        assert_eq!(plan.count, 1);
        assert_eq!(plan.regions.len(), 2);
        assert_eq!(plan.regions[0].x, 960.0);
        assert_eq!(plan.regions[0].y, 300.0);
        assert_eq!(plan.regions[0].range.as_deref(), Some("B2:C3"));
        assert!(plan.regions.iter().all(|region| region.rtl));
        assert_eq!(
            geometry::dimensions(&plan.regions[0], 96, small).unwrap(),
            (64, 40)
        );
        assert!(geometry::plan(
            &ready,
            &request,
            Limits {
                max_images: 1,
                ..small
            }
        )
        .is_err());
    }
}
