//! Inert text presentation for an already-loaded main-document response.

pub(super) fn html(url: &str, content: &str) -> String {
    let escape = |text: &str| {
        text.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('"', "&quot;")
    };
    format!("<!doctype html><meta charset=utf-8><meta http-equiv=Content-Security-Policy content=\"default-src 'none'; style-src 'unsafe-inline'\"><title>Source {}</title><style>body{{margin:16px}}pre{{white-space:pre-wrap;overflow-wrap:anywhere}}</style><pre>{}</pre>", escape(url), escape(content))
}

#[cfg(test)]
mod tests {
    use super::html;
    #[test]
    fn source_is_inert_text() {
        let html = html(
            "https://example.invalid/?x=\"<",
            "<script>alert('&')</script>",
        );
        assert!(html.contains("default-src 'none'"));
        assert!(html.contains("&lt;script&gt;alert('&amp;')&lt;/script&gt;"));
        assert!(!html.contains("<script>"));
        assert!(html.contains("?x=&quot;&lt;"));
    }
}
