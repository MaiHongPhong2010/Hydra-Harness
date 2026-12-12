//! Resolve the executables and frontend belonging to one native installation.

use serde::Deserialize;
use std::{
    ffi::OsStr,
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
};

pub const FILE: &str = "hydra-native.json";
const MAX_DESCRIPTOR_BYTES: u64 = 32 * 1024;

/// Canonical paths validated against the directory containing the installation descriptor.
#[derive(Debug, PartialEq, Eq)]
pub struct Installation {
    pub desktop: PathBuf,
    pub host: PathBuf,
    pub frontend: PathBuf,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Descriptor {
    format_version: u32,
    desktop: String,
    host: String,
    frontend: String,
}

/// Load a present descriptor or return `None` when no descriptor exists beside the executable.
/// A present invalid descriptor returns an error, including missing or escaping package members.
pub fn load(executable: &Path) -> io::Result<Option<Installation>> {
    let executable = executable.canonicalize()?;
    let root = executable
        .parent()
        .ok_or_else(|| invalid("the executable has no installation directory"))?;
    let path = root.join(FILE);
    let metadata = match fs::symlink_metadata(&path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    if !metadata.file_type().is_file() || metadata.len() > MAX_DESCRIPTOR_BYTES {
        return Err(invalid(
            "native installation descriptor must be a bounded regular file",
        ));
    }
    let mut bytes = Vec::new();
    File::open(path)?
        .take(MAX_DESCRIPTOR_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_DESCRIPTOR_BYTES {
        return Err(invalid(
            "native installation descriptor exceeds its byte limit",
        ));
    }
    let descriptor: Descriptor = serde_json::from_slice(&bytes)
        .map_err(|_| invalid("invalid native installation descriptor fields"))?;
    if descriptor.format_version != 1 {
        return Err(invalid(
            "unsupported native installation descriptor version",
        ));
    }
    let desktop = member(root, &descriptor.desktop, false)?;
    let host = member(root, &descriptor.host, false)?;
    let frontend = member(root, &descriptor.frontend, true)?;
    if desktop.parent() != Some(root)
        || host.parent() != Some(root)
        || desktop == host
        || executable != desktop && executable != host
    {
        return Err(invalid(
            "native installation executables must be distinct beside the descriptor and include the caller",
        ));
    }
    let index = frontend.join("index.html").canonicalize()?;
    if !index.starts_with(&frontend) || !index.is_file() {
        return Err(invalid(
            "native frontend index must remain inside its frontend directory",
        ));
    }
    Ok(Some(Installation {
        desktop,
        host,
        frontend,
    }))
}

fn member(root: &Path, name: &str, directory: bool) -> io::Result<PathBuf> {
    if name.is_empty()
        || name.chars().any(|ch| {
            ch.is_control() || matches!(ch, '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
        })
        || name
            .split('/')
            .any(|part| part.is_empty() || matches!(part, "." | "..") || part.ends_with(['.', ' ']))
    {
        return Err(invalid(
            "native installation members require portable relative paths",
        ));
    }
    let path = root.join(name).canonicalize()?;
    if !path.starts_with(root)
        || if directory {
            !path.is_dir()
        } else {
            !path.is_file()
        }
    {
        return Err(invalid(
            "native installation member has an invalid location or type",
        ));
    }
    Ok(path)
}

/// Resolve an explicit absolute profile or the dedicated `.hydra/native-host` user directory.
/// The returned path may not exist; the caller owns its creation and profile admission.
pub fn profile_home(configured: Option<&OsStr>, user_home: Option<PathBuf>) -> io::Result<PathBuf> {
    let path = match configured {
        Some(value) => {
            if value.to_string_lossy().trim().is_empty() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "HYDRA_HOME must not be blank",
                ));
            }
            PathBuf::from(value)
        }
        None => user_home
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::NotFound,
                    "the user home directory is unavailable",
                )
            })?
            .join(".hydra/native-host"),
    };
    if !path.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "native profile directory must be absolute",
        ));
    }
    Ok(path)
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    fn package(root: &Path) -> (PathBuf, Value) {
        fs::create_dir(root).unwrap();
        let desktop = format!("hydra-desktop-rust{}", std::env::consts::EXE_SUFFIX);
        let host = format!("hydra-host-rust{}", std::env::consts::EXE_SUFFIX);
        fs::write(root.join(&desktop), b"desktop fixture").unwrap();
        fs::write(root.join(&host), b"host fixture").unwrap();
        fs::create_dir(root.join("web-dist")).unwrap();
        fs::write(
            root.join("web-dist/index.html"),
            b"<title>Native Hydra</title>",
        )
        .unwrap();
        let descriptor =
            json!({"formatVersion":1,"desktop":desktop,"host":host,"frontend":"web-dist"});
        (
            root.join(descriptor["desktop"].as_str().unwrap()),
            descriptor,
        )
    }

    fn write(root: &Path, descriptor: &Value) {
        fs::write(root.join(FILE), serde_json::to_vec(descriptor).unwrap()).unwrap();
    }

    #[test]
    fn relocated_package_resolves_both_entrypoints_from_its_own_directory() {
        let temporary = tempfile::tempdir().unwrap();
        let original = temporary.path().join("original");
        let (desktop, descriptor) = package(&original);
        write(&original, &descriptor);
        let initial = load(&desktop).unwrap().unwrap();
        assert_eq!(load(&initial.host).unwrap(), Some(initial));
        let moved = temporary.path().join("Moved Native Package");
        fs::rename(&original, &moved).unwrap();
        let installation = load(&moved.join(descriptor["desktop"].as_str().unwrap()))
            .unwrap()
            .unwrap();
        assert_eq!(
            installation.desktop,
            moved
                .join(descriptor["desktop"].as_str().unwrap())
                .canonicalize()
                .unwrap()
        );
        assert_eq!(
            installation.host,
            moved
                .join(descriptor["host"].as_str().unwrap())
                .canonicalize()
                .unwrap()
        );
        assert_eq!(
            installation.frontend,
            moved.join("web-dist").canonicalize().unwrap()
        );
    }

    #[test]
    fn absent_descriptor_is_distinct_from_invalid_present_descriptors() {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().join("package");
        let (desktop, descriptor) = package(&root);
        assert_eq!(load(&desktop).unwrap(), None);
        for value in [
            json!({}),
            json!(null),
            json!({"formatVersion":2,"desktop":"a","host":"b","frontend":"c"}),
            {
                let mut value = descriptor.clone();
                value["extra"] = json!(true);
                value
            },
        ] {
            write(&root, &value);
            let bytes = fs::read(root.join(FILE)).unwrap();
            assert_eq!(
                load(&desktop).unwrap_err().kind(),
                io::ErrorKind::InvalidData
            );
            assert_eq!(fs::read(root.join(FILE)).unwrap(), bytes);
        }
        fs::write(root.join(FILE), b"{").unwrap();
        assert!(load(&desktop).is_err());
        fs::write(
            root.join(FILE),
            br#"{"formatVersion":1,"formatVersion":1,"desktop":"a","host":"b","frontend":"c"}"#,
        )
        .unwrap();
        assert!(load(&desktop).is_err());
        fs::write(
            root.join(FILE),
            vec![b' '; MAX_DESCRIPTOR_BYTES as usize + 1],
        )
        .unwrap();
        assert_eq!(
            load(&desktop).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }

    #[test]
    fn portable_member_paths_reject_traversal_and_windows_path_aliases() {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().join("package");
        let (desktop, descriptor) = package(&root);
        for field in ["desktop", "host", "frontend"] {
            for name in [
                "",
                "/outside",
                "../outside",
                "./host",
                "bin//host",
                "bin/../host",
                "host/",
                r"C:\host",
                r"\\server\host",
                r"bin\host",
                "host:stream",
                "host.",
                "host ",
            ] {
                let mut value = descriptor.clone();
                value[field] = json!(name);
                write(&root, &value);
                assert_eq!(
                    load(&desktop).unwrap_err().kind(),
                    io::ErrorKind::InvalidData,
                    "{field}: {name}"
                );
            }
        }
    }

    #[test]
    fn package_members_have_owned_types_and_both_binaries_are_distinct() {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().join("package");
        let (desktop, descriptor) = package(&root);
        let mut same = descriptor.clone();
        same["host"] = same["desktop"].clone();
        write(&root, &same);
        assert!(load(&desktop).is_err());
        write(&root, &descriptor);
        let unrelated = root.join("unrelated-executable");
        fs::write(&unrelated, b"another fixture").unwrap();
        assert!(load(&unrelated).is_err());
        let mut directory = descriptor.clone();
        directory["host"] = json!("web-dist");
        write(&root, &directory);
        assert!(load(&desktop).is_err());
        let mut file = descriptor.clone();
        file["frontend"] = file["host"].clone();
        write(&root, &file);
        assert!(load(&desktop).is_err());
        write(&root, &descriptor);
        fs::remove_file(root.join("web-dist/index.html")).unwrap();
        assert!(load(&desktop).is_err());
        fs::create_dir(root.join("web-dist/index.html")).unwrap();
        assert!(load(&desktop).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_descriptor_and_escaping_members_cannot_be_native_fallbacks() {
        use std::os::unix::fs::symlink;
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().join("package");
        let (desktop, descriptor) = package(&root);
        let outside = temporary.path().join("outside");
        fs::write(&outside, serde_json::to_vec(&descriptor).unwrap()).unwrap();
        symlink(&outside, root.join(FILE)).unwrap();
        assert!(load(&desktop).is_err());
        fs::remove_file(root.join(FILE)).unwrap();
        symlink("missing", root.join(FILE)).unwrap();
        assert!(load(&desktop).is_err());
        fs::remove_file(root.join(FILE)).unwrap();
        symlink(&outside, root.join("host-link")).unwrap();
        let mut escaped = descriptor.clone();
        escaped["host"] = json!("host-link");
        write(&root, &escaped);
        assert!(load(&desktop).is_err());
        write(&root, &descriptor);
        fs::remove_file(root.join("web-dist/index.html")).unwrap();
        symlink(&outside, root.join("web-dist/index.html")).unwrap();
        assert!(load(&desktop).is_err());
    }

    #[test]
    fn profile_resolution_is_absolute_explicit_and_leaves_creation_to_the_caller() {
        let temporary = tempfile::tempdir().unwrap();
        let selected = temporary.path().join("Selected Native Data");
        assert_eq!(
            profile_home(Some(selected.as_os_str()), None).unwrap(),
            selected
        );
        assert!(!selected.exists());
        let default = profile_home(None, Some(temporary.path().to_owned())).unwrap();
        assert_eq!(default, temporary.path().join(".hydra/native-host"));
        assert!(!default.exists());
        for value in ["", " \t", "relative", "~/native-host"] {
            assert!(
                profile_home(Some(OsStr::new(value)), Some(temporary.path().to_owned())).is_err()
            );
        }
        assert!(profile_home(None, None).is_err());
        assert!(profile_home(None, Some(PathBuf::from("relative"))).is_err());
    }
}
