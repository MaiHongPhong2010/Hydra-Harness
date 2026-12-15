//! Keep website icon URLs and image loading inside the browser context.
use super::{bookmarks::Bookmarks, bookmarks_changed, external_link};
use futures_util::{stream, StreamExt};
use gtk::{cairo, gdk, gdk_pixbuf, gio, glib, prelude::*};
use serde::{Deserialize, Deserializer};
use soup::{prelude::*, AuthManager, Message, MessageFlags, Session};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
    time::Duration,
};
use tauri::{AppHandle, Url};
use webkit2gtk::{FaviconDatabaseExt, LoadEvent, WebContextExt, WebView, WebViewExt};

const DATA_PREFIX: &str = "data:image/png;base64,";
const ICON_SIZE: i32 = 24;
const MAX_ICON_BYTES: usize = 256 * 1024;

#[derive(Default)]
pub(super) struct Icon {
    revision: u64,
    pub(super) png: Option<String>,
}

fn encode(surface: cairo::Surface) -> Option<String> {
    let source = cairo::ImageSurface::try_from(surface).ok()?;
    let (width, height) = (source.width(), source.height());
    if width <= 0 || height <= 0 {
        return None;
    }
    let size = ICON_SIZE;
    let scaled = cairo::ImageSurface::create(cairo::Format::ARgb32, size, size).ok()?;
    let context = cairo::Context::new(&scaled).ok()?;
    let scale = f64::from(size) / f64::from(width.max(height));
    context.translate(
        (f64::from(size) - f64::from(width) * scale) / 2.0,
        (f64::from(size) - f64::from(height) * scale) / 2.0,
    );
    context.scale(scale, scale);
    context.set_source_surface(&source, 0.0, 0.0).ok()?;
    context.paint().ok()?;
    let image = gdk::pixbuf_get_from_surface(&scaled, 0, 0, size, size)?;
    encode_png(&image)
}

fn encode_png(image: &gdk_pixbuf::Pixbuf) -> Option<String> {
    let bytes = image.save_to_bufferv("png", &[]).ok()?;
    Some(format!("{DATA_PREFIX}{}", glib::base64_encode(&bytes)))
}

pub(super) fn source_url(value: &str, host: &Url) -> Option<Url> {
    let mut url = external_link(value, host).ok()?;
    // DNS aliases must not reach the local Host through a background image request.
    if url.port_or_known_default() == host.port_or_known_default() {
        return None;
    }
    url.set_fragment(None);
    Some(url)
}

pub(super) fn restore_imported(
    app: AppHandle,
    host: Url,
    bookmarks: Arc<Bookmarks>,
    sources: Vec<(String, Url, Url)>,
) {
    let main = glib::MainContext::new();
    let _ = main.with_thread_default(|| {
        main.block_on(async {
            let session = Session::builder().timeout(5).build();
            session.remove_feature_by_type(AuthManager::static_type());
            let mut recovered = stream::iter(sources)
                .map(|(id, page, icon)| async {
                    let png = glib::future_with_timeout(
                        Duration::from_secs(5),
                        fetch_icon(&session, &host, icon),
                    )
                    .await
                    .ok()
                    .flatten();
                    (id, page, png)
                })
                .buffer_unordered(4);
            while let Some((id, page, png)) = recovered.next().await {
                if let Some(png) = png {
                    if bookmarks
                        .remember_icon(&page, Some(&id), png)
                        .unwrap_or(false)
                    {
                        bookmarks_changed(&app, &host);
                    }
                }
            }
        })
    });
}

async fn fetch_icon(session: &Session, host: &Url, mut url: Url) -> Option<String> {
    for _ in 0..4 {
        let request = Message::new("GET", url.as_str()).ok()?;
        request.add_flags(MessageFlags::NO_REDIRECT);
        request.request_headers()?.append("Accept", "image/*");
        let body = session
            .send_future(&request, glib::Priority::DEFAULT)
            .await
            .ok()?;
        let headers = request.response_headers()?;
        match request.status_code() {
            301 | 302 | 303 | 307 | 308 => {
                let destination = url.join(&headers.one("Location")?).ok()?;
                body.close_future(glib::Priority::DEFAULT).await.ok()?;
                url = source_url(destination.as_str(), host)?;
            }
            200 if headers.content_length() <= MAX_ICON_BYTES as i64 => {
                let mut bytes = Vec::new();
                loop {
                    let next = body
                        .read_bytes_future(16 * 1024, glib::Priority::DEFAULT)
                        .await
                        .ok()?;
                    if next.is_empty() {
                        break;
                    }
                    if bytes.len() + next.len() > MAX_ICON_BYTES {
                        return None;
                    }
                    bytes.extend_from_slice(next.as_ref());
                }
                let mime = headers.content_type().map(|(kind, _)| kind);
                return decode_icon(&bytes, mime.as_deref());
            }
            _ => return None,
        }
    }
    None
}

fn decode_icon(bytes: &[u8], mime: Option<&str>) -> Option<String> {
    let kind = match bytes {
        [0x89, b'P', b'N', b'G', 13, 10, 26, 10, ..] => "png",
        [0xff, 0xd8, 0xff, ..] => "jpeg",
        [b'G', b'I', b'F', b'8', _, b'a', ..] => "gif",
        [0, 0, 1, 0, ..] => "ico",
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => "webp",
        _ if mime == Some("image/svg+xml") => "svg",
        _ => return None,
    };
    let loader = gdk_pixbuf::PixbufLoader::with_type(kind).ok()?;
    let valid = Rc::new(Cell::new(false));
    let size_valid = valid.clone();
    loader.connect_size_prepared(move |loader, width, height| {
        if !(1..=1024).contains(&width) || !(1..=1024).contains(&height) {
            loader.set_size(1, 1);
            return;
        }
        size_valid.set(true);
        let max = width.max(height);
        loader.set_size(
            (width * ICON_SIZE / max).max(1),
            (height * ICON_SIZE / max).max(1),
        );
    });
    let result = loader.write(bytes);
    let closed = loader.close();
    result.ok()?;
    closed.ok()?;
    if !valid.get() {
        return None;
    }
    let image = loader.pixbuf()?;
    encode_png(&image)
}

pub(super) fn deserialize<'de, D: Deserializer<'de>>(input: D) -> Result<Option<String>, D::Error> {
    let value = serde_json::Value::deserialize(input)?;
    let png = value.as_str().and_then(|text| {
        let encoded = text.strip_prefix(DATA_PREFIX)?;
        if encoded.len() > 12_000 {
            return None;
        }
        let bytes = glib::base64_decode(encoded);
        if !bytes.starts_with(b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR") {
            return None;
        }
        let width = u32::from_be_bytes(bytes.get(16..20)?.try_into().ok()?);
        let height = u32::from_be_bytes(bytes.get(20..24)?.try_into().ok()?);
        if !(1..=64).contains(&width) || !(1..=64).contains(&height) {
            return None;
        }
        Some(format!("{DATA_PREFIX}{}", glib::base64_encode(&bytes)))
    });
    Ok(png)
}

pub(super) fn attach(
    view: &WebView,
    app: AppHandle,
    host: Url,
    bookmarks: Arc<Bookmarks>,
) -> Rc<RefCell<Icon>> {
    let icon = Rc::new(RefCell::new(Icon::default()));
    let Some(database) = view
        .context()
        .and_then(|context| context.favicon_database())
    else {
        return icon;
    };
    let refresh = {
        let icon = icon.clone();
        move |view: &WebView| {
            let Some(url) = view.uri().and_then(|url| external_link(&url, &host).ok()) else {
                return;
            };
            if view.is_loading() {
                return;
            }
            let revision = {
                let mut state = icon.borrow_mut();
                state.revision += 1;
                state.revision
            };
            let (icon, app, host, bookmarks) =
                (icon.clone(), app.clone(), host.clone(), bookmarks.clone());
            let page_url = url.to_string();
            database.favicon(&page_url, None::<&gio::Cancellable>, move |result| {
                let mut state = icon.borrow_mut();
                if state.revision != revision {
                    return;
                }
                let png = result.ok().and_then(encode);
                if state.png == png {
                    return;
                }
                state.png = png.clone();
                if let Some(png) = png {
                    tauri::async_runtime::spawn_blocking(move || {
                        if bookmarks.remember_icon(&url, None, png).unwrap_or(false) {
                            bookmarks_changed(&app, &host);
                        }
                    });
                }
            });
        }
    };
    view.connect_favicon_notify(refresh.clone());
    let state = icon.clone();
    view.connect_load_changed(move |view, event| match event {
        LoadEvent::Started => {
            let mut state = state.borrow_mut();
            state.revision += 1;
            state.png = None;
        }
        LoadEvent::Finished => refresh(view),
        _ => {}
    });
    icon
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_credentials_and_addresses_on_the_host_port() {
        let host = Url::parse("http://127.0.0.1:3030").unwrap();
        for input in [
            "http://localhost:3030/icon",
            "http://other.test:3030/icon",
            "https://user:secret@example.test/icon",
            "file:///tmp/icon",
        ] {
            assert!(source_url(input, &host).is_none());
        }
        assert_eq!(
            source_url("https://example.test/icon?v=1#fragment", &host)
                .unwrap()
                .as_str(),
            "https://example.test/icon?v=1"
        );
    }
}
