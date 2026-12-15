//! Translate absolute paths within one WSL distribution's Windows file share.

use std::io;

pub(crate) fn valid_distro(name: &str) -> bool {
    name.encode_utf16().count() <= 128 && crate::files::validate_name(name).is_ok()
        && !name.starts_with('-') && !name.chars().any(char::is_control)
}

pub(crate) fn distro_catalog(bytes: &[u8]) -> io::Result<Vec<String>> {
    let names = if bytes.starts_with(&[0xff, 0xfe]) || bytes.contains(&0) {
        if bytes.len() % 2 != 0 {
            return Err(io::Error::other("Invalid WSL distribution list"));
        }
        let wide = bytes.chunks_exact(2).map(|pair| u16::from_le_bytes([pair[0], pair[1]])).collect::<Vec<_>>();
        String::from_utf16(&wide).map_err(io::Error::other)?
    } else {
        std::str::from_utf8(bytes).map_err(io::Error::other)?.to_owned()
    };
    let mut names = names.trim_start_matches('\u{feff}').lines().map(|line| line.trim_end_matches('\r'))
        .filter(|line| valid_distro(line)).map(str::to_owned).collect::<Vec<_>>();
    names.sort_unstable();
    names.dedup();
    Ok(names)
}

pub(crate) fn windows_path(distro: &str, linux: &str) -> io::Result<String> {
    let relative = linux.strip_prefix('/').ok_or_else(invalid_path)?;
    validate_parts(relative, '/')?;
    Ok(format!(
        r"\\wsl.localhost\{distro}\{}",
        relative.replace('/', r"\")
    ))
}

pub(crate) fn linux_path(distro: &str, windows: &str) -> io::Result<String> {
    let unc = if let Some(verbatim) = windows
        .get(..8)
        .filter(|prefix| prefix.eq_ignore_ascii_case(r"\\?\UNC\"))
    {
        &windows[verbatim.len()..]
    } else {
        windows.strip_prefix(r"\\").ok_or_else(invalid_path)?
    };
    let mut parts = unc.splitn(3, '\\');
    let server = parts.next().ok_or_else(invalid_path)?;
    let share = parts.next().ok_or_else(invalid_path)?;
    if (!server.eq_ignore_ascii_case("wsl.localhost") && !server.eq_ignore_ascii_case("wsl$"))
        || share.to_lowercase() != distro.to_lowercase()
    {
        return Err(invalid_path());
    }
    let relative = parts.next().unwrap_or("");
    validate_parts(relative, '\\')?;
    Ok(format!("/{}", relative.replace('\\', "/")))
}

fn validate_parts(path: &str, separator: char) -> io::Result<()> {
    if !path.is_empty() {
        for piece in path.split(separator) {
            crate::files::validate_name(piece).map_err(|_| invalid_path())?;
            if piece.chars().any(char::is_control) {
                return Err(invalid_path());
            }
        }
    }
    Ok(())
}

fn invalid_path() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "Expected a path in the selected WSL distribution",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_unicode_wsl_catalogs_without_accepting_option_names() {
        let text = "\u{feff}Ubuntu tiếng Việt\r\nDebian\r\n--exec\r\nDebian\r\n";
        let wide = text.encode_utf16().flat_map(u16::to_le_bytes).collect::<Vec<_>>();
        let expected = ["Debian", "Ubuntu tiếng Việt"];
        assert_eq!(distro_catalog(&wide).unwrap(), expected);
        assert_eq!(distro_catalog(text.as_bytes()).unwrap(), expected);
        assert!(distro_catalog(&[0xff, 0xfe, 0]).is_err());
    }

    #[test]
    fn translates_the_distro_root_and_preserves_workspace_names() {
        let distro = "Ubuntu Test";
        let linux = "/home/Phong/Workspace # tiếng Việt";
        let native = r"\\wsl.localhost\Ubuntu Test\home\Phong\Workspace # tiếng Việt";
        assert_eq!(windows_path(distro, linux).unwrap(), native);
        assert_eq!(linux_path(distro, native).unwrap(), linux);
        assert_eq!(
            linux_path(
                distro,
                r"\\?\UNC\WSL$\UBUNTU TEST\home\Phong\Workspace # tiếng Việt"
            )
            .unwrap(),
            linux
        );
        assert_eq!(
            linux_path(distro, &windows_path(distro, "/").unwrap()).unwrap(),
            "/"
        );
    }

    #[test]
    fn rejects_other_shares_and_ambiguous_components() {
        for linux in [
            "relative",
            "/home/../work",
            "/home//work",
            "/home/windows\\drive",
            "/home/file:stream",
            "/home/line\nfeed",
        ] {
            assert!(windows_path("Ubuntu", linux).is_err(), "{linux:?}");
        }
        for native in [
            r"C:\home\work",
            r"\\example\Ubuntu\work",
            r"\\wsl$\Other\work",
            r"\\wsl$\Ubuntu\..\Other\work",
            r"\\?\UNC\wsl$\Ubuntu\home\bad:stream",
            r"\\wsl.localhost\Ubuntu\home\bad/name",
        ] {
            assert!(linux_path("Ubuntu", native).is_err(), "{native:?}");
        }
    }
}
