//! Maps only a volume root; destination components are never opened or created.

use std::{fs, io};
use windows::{Win32::Storage::FileSystem::GetVolumeNameForVolumeMountPointW, core::HSTRING};

fn volume_root(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 49
        && bytes[..11].eq_ignore_ascii_case(br"\\?\Volume{")
        && &bytes[47..] == br"}\"
        && bytes[11..47].iter().enumerate().all(|(index, byte)| {
            if matches!(index, 8 | 13 | 18 | 23) {
                *byte == b'-'
            } else {
                byte.is_ascii_hexdigit()
            }
        })
}

fn dos_root(value: &str) -> io::Result<String> {
    let bytes = value.as_bytes();
    if bytes.len() < 7
        || !value.starts_with(r"\\?\")
        || !bytes[4].is_ascii_alphabetic()
        || &bytes[5..7] != br":\"
        || value.contains('\0')
    {
        return Err(io::Error::other(
            "The download volume has no conventional DOS path",
        ));
    }
    let mut root = value[4..].to_owned();
    if !root.ends_with('\\') {
        root.push('\\');
    }
    Ok(root)
}

fn same_volume(requested: &str, observed: &str) -> io::Result<()> {
    if !volume_root(observed) || !requested.eq_ignore_ascii_case(observed) {
        return Err(io::Error::other("The download volume mapping changed"));
    }
    Ok(())
}

fn volume_identity(value: &str) -> io::Result<String> {
    let mut roundtrip = [0u16; 50];
    unsafe { GetVolumeNameForVolumeMountPointW(&HSTRING::from(value), &mut roundtrip) }
        .map_err(io::Error::other)?;
    let length = roundtrip
        .iter()
        .position(|unit| *unit == 0)
        .ok_or_else(|| io::Error::other("Invalid volume identity"))?;
    let observed = String::from_utf16(&roundtrip[..length]).map_err(io::Error::other)?;
    if !volume_root(&observed) {
        return Err(io::Error::other("Invalid native volume identity"));
    }
    Ok(observed)
}

pub(crate) fn resolve_volume_root(value: &str) -> io::Result<String> {
    if !volume_root(value) {
        return Err(io::Error::other("Invalid download volume GUID root"));
    }
    let expected = volume_identity(value)?;
    let canonical = fs::canonicalize(value)?;
    let root = dos_root(
        canonical
            .to_str()
            .ok_or_else(|| io::Error::other("The download volume path is not Unicode"))?,
    )?;
    same_volume(&expected, &volume_identity(&root)?)?;
    Ok(root)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROOT: &str = r"\\?\Volume{12345678-1234-1234-1234-123456789abc}\";

    #[test]
    fn admits_only_complete_volume_roots_and_preserves_drive_mount_paths() {
        assert!(volume_root(ROOT));
        assert!(volume_root(&ROOT.to_ascii_uppercase()));
        for invalid in [r"C:\", r"\\server\share\", r"\\?\Volume{bad}\", ""] {
            assert!(!volume_root(invalid));
            assert!(resolve_volume_root(invalid).is_err());
        }
        assert!(!volume_root(&format!("{ROOT}missing")));
        assert_eq!(dos_root(r"\\?\C:\").unwrap(), r"C:\");
        assert_eq!(dos_root(r"\\?\C:\mount").unwrap(), r"C:\mount\");
        for invalid in [ROOT, r"\\?\UNC\server\share\", r"C:\", r"\Device\volume"] {
            assert!(dos_root(invalid).is_err());
        }
    }

    #[test]
    fn refuses_a_different_or_unresolvable_volume_identity() {
        assert!(same_volume(ROOT, &ROOT.to_ascii_uppercase()).is_ok());
        assert!(same_volume(ROOT, &ROOT.replace("12345678", "87654321")).is_err());
        assert!(same_volume(ROOT, r"C:\").is_err());
    }

    #[test]
    fn native_root_matches_an_owned_directory_and_leaves_its_missing_suffix_uncreated() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory = std::env::current_dir().unwrap().join(format!(
            ".native-volume-test-{}-{nonce}",
            std::process::id()
        ));
        fs::create_dir(&directory).unwrap();
        let canonical = fs::canonicalize(&directory).unwrap();
        let regular = dos_root(canonical.to_str().unwrap()).unwrap();
        let drive = &regular[..3];
        let mut name = [0u16; 50];
        unsafe { GetVolumeNameForVolumeMountPointW(&HSTRING::from(drive), &mut name) }.unwrap();
        let length = name.iter().position(|unit| *unit == 0).unwrap();
        let guid = String::from_utf16(&name[..length]).unwrap();
        let resolved = resolve_volume_root(&guid).unwrap();
        let suffix = &regular[3..];
        assert_eq!(
            fs::canonicalize(format!("{guid}{suffix}")).unwrap(),
            canonical
        );
        assert_eq!(
            fs::canonicalize(format!("{resolved}{suffix}")).unwrap(),
            canonical
        );
        let missing = format!("{resolved}{suffix}not-created\\downloads");
        assert!(!std::path::Path::new(&missing).exists());
        assert_eq!(resolve_volume_root(&guid).unwrap(), resolved);
        assert!(!std::path::Path::new(&missing).exists());
        fs::remove_dir(directory).unwrap();
    }
}
