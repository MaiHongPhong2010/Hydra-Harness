//! Verify a selected-distro probe against one Host-approved canonical Linux path.
use serde_json::Value;
use std::{io, path::PathBuf};

pub(super) struct Mapping { pub native: PathBuf, pub forward: String, pub bytes: u64 }

fn invalid() -> io::Error { io::Error::other("The approved WSL upload has no verified local Windows-volume mapping") }

pub(super) fn parse(approved: &str, output: &[u8]) -> io::Result<Mapping> {
    let output = std::str::from_utf8(output).map_err(|_| invalid())?;
    let fields = output.split('\0').collect::<Vec<_>>();
    let [canonical, forward, native, reverse, original, returned, target, source, mount, ""] = fields.as_slice() else { return Err(invalid()); };
    if *canonical != approved || forward.is_empty() || reverse.is_empty() || !reverse.starts_with('/')
        || [canonical, forward, native, reverse, target, source].iter().any(|value| value.len() > 32_768 || value.chars().any(char::is_control))
        || original != returned {
        return Err(invalid());
    }
    let numbers = original.split(':').map(str::parse::<u64>).collect::<Result<Vec<_>, _>>().map_err(|_| invalid())?;
    if numbers.len() != 3 || numbers[1] == 0 { return Err(invalid()); }
    let bytes = source.as_bytes();
    if bytes.len() != 3 || !bytes[0].is_ascii_alphabetic() || bytes[1..] != *b":\\" { return Err(invalid()); }
    let mount: Value = serde_json::from_str(mount).map_err(|_| invalid())?;
    let mounts = mount["filesystems"].as_array().filter(|mounts| mounts.len() == 1).ok_or_else(invalid)?;
    let mount = &mounts[0];
    if mount["target"].as_str() != Some(target) || mount["source"].as_str() != Some(source) || mount["fsroot"] != "/" {
        return Err(invalid());
    }
    match mount["fstype"].as_str() {
        Some("drvfs") => {}
        Some("9p") => {
            let options = mount["options"].as_str().ok_or_else(invalid)?;
            let expected = format!("aname=drvfs;path={source}");
            if !options.split(',').any(|part| part == expected || part.strip_prefix(&expected).is_some_and(|tail| tail.starts_with(';'))) {
                return Err(invalid());
            }
        }
        _ => return Err(invalid()),
    }
    let relative = if *target == "/" { approved.strip_prefix('/') }
        else { approved.strip_prefix(target).and_then(|tail| tail.strip_prefix('/')) }.ok_or_else(invalid)?;
    if relative.is_empty() || relative.split('/').any(|part| part.is_empty() || matches!(part, "." | "..") || part.contains(['\\', ':'])) {
        return Err(invalid());
    }
    let expected = format!("{source}{}", relative.replace('/', "\\"));
    if *native != expected { return Err(invalid()); }
    Ok(Mapping { native: PathBuf::from(expected), forward: (*forward).into(), bytes: numbers[2] })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn proof(path: &str, target: &str) -> Vec<u8> {
        let relative = path.strip_prefix(target).unwrap().trim_start_matches('/');
        let native = format!("D:\\{}", relative.replace('/', "\\"));
        let mount = json!({"filesystems":[{"target":target,"source":"D:\\","fstype":"9p","fsroot":"/",
            "options":"rw,aname=drvfs;path=D:\\;uid=1000"}]}).to_string();
        [path, &native, &native, "/mnt/d/alias", "70:125:22", "70:125:22", target, "D:\\", &mount, ""].join("\0").into_bytes()
    }
    #[test]
    fn accepts_exact_standard_and_custom_whole_volume_mounts() {
        for (path, target) in [("/mnt/d/Folder/upload.bin", "/mnt/d"), ("/Drives/Data Space/Thư mục/tệp.bin", "/Drives/Data Space")] {
            let mapping = parse(path, &proof(path, target)).unwrap();
            assert_eq!(mapping.bytes, 22);
            assert!(mapping.native.to_str().unwrap().starts_with("D:\\"));
        }
    }
    #[test]
    fn rejects_changed_mounts_identities_and_unrelated_native_paths() {
        let path = "/mnt/d/Folder/upload.bin";
        let original = String::from_utf8(proof(path, "/mnt/d")).unwrap();
        for changed in [original.replacen("70:125:22", "71:125:22", 1),
            original.replace("\"fsroot\":\"/\"", "\"fsroot\":\"/subset\""),
            original.replace("\"fstype\":\"9p\"", "\"fstype\":\"ext4\""),
            original.replace("aname=drvfs", "aname=other"),
            original.replacen("D:\\Folder\\upload.bin\0/mnt/d/alias", "E:\\Folder\\upload.bin\0/mnt/d/alias", 1),
            original.replacen("/mnt/d\0D:\\", "/mnt/other\0D:\\", 1),
            original.trim_end_matches('\0').into(),
        ] { assert!(parse(path, changed.as_bytes()).is_err()); }
        assert!(parse("/mnt/d/other.bin", original.as_bytes()).is_err());
    }
}
