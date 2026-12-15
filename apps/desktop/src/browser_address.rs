//! Interpret text from a Browser address bar before platform-specific navigation checks.
use tauri::Url;

pub(crate) fn google_search(query: &str) -> Url {
    let mut search = Url::parse("https://www.google.com/search").expect("fixed search URL");
    search.query_pairs_mut().append_pair("q", query);
    search
}

pub(crate) fn parse(input: &str) -> Result<Url, &'static str> {
    let input = input.trim();
    if input.is_empty() || input.len() > 4_096 || input.chars().any(char::is_control) {
        return Err("Enter a web address or search query");
    }
    let invalid_address = "This address cannot be opened in the embedded browser";
    let has_scheme = input.split_once(':').is_some_and(|(scheme, rest)| {
        !scheme.is_empty()
            && scheme
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"+.-".contains(&byte))
            && (rest.starts_with("//")
                || matches!(
                    scheme.to_ascii_lowercase().as_str(),
                    "http" | "https" | "about" | "file" | "data" | "javascript" | "blob"
                        | "mailto" | "tel" | "sms" | "view-source"
                )
                || (scheme.len() == 1 && rest.starts_with(['/', '\\'])))
    });
    let authority = input.split(['/', '?', '#']).next().unwrap_or_default();
    let name = authority.split(':').next().unwrap_or_default().trim_end_matches('.');
    let local = name.eq_ignore_ascii_case("localhost") || name.starts_with("127.");
    let bracketed = authority.starts_with('[');
    let url = match Url::parse(input) {
        Ok(url) if matches!(url.scheme(), "http" | "https" | "about") => url,
        _ if has_scheme
            || input.starts_with(['/', '\\'])
            || ["./", "../", "~/"].iter().any(|prefix| input.starts_with(prefix)) =>
        {
            return Err(invalid_address);
        }
        _ if !input.chars().any(char::is_whitespace) && (local || bracketed || name.contains('.')) =>
        {
            let scheme = if local || bracketed { "http" } else { "https" };
            Url::parse(&format!("{scheme}://{input}")).map_err(|_| invalid_address)?
        }
        _ => google_search(input),
    };
    Ok(url)
}

#[cfg(test)]
mod tests {
    use super::parse;

    #[test]
    fn opens_hostnames_and_encodes_queries() {
        assert_eq!(parse("example.test/path").unwrap().as_str(), "https://example.test/path");
        assert_eq!(parse("localhost:3000").unwrap().as_str(), "http://localhost:3000/");
        let search = parse("  Tiếng Việt & Rust  ").unwrap();
        assert_eq!(search.host_str(), Some("www.google.com"));
        assert_eq!(search.query_pairs().next().unwrap().1, "Tiếng Việt & Rust");
    }

    #[test]
    fn local_paths_and_explicit_unsafe_schemes_are_never_search_queries() {
        for input in [r"C:\Users\private", "./private", "file:///private", "javascript:alert(1)"] {
            assert!(parse(input).is_err(), "{input}");
        }
    }
}
