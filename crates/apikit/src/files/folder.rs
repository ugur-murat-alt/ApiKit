//! A folder with a built web interface.
use super::{blocking, media, FileReply};
use crate::AppError;
use axum::{
    http::{header, HeaderMap, HeaderValue, StatusCode, Uri},
    response::{IntoResponse, Response},
};
use std::{
    fs::File,
    io,
    path::{Path, PathBuf},
    sync::Arc,
};

const INDEX: &str = "index.html";

type SetHeaders = dyn Fn(&str, &mut HeaderMap) + Send + Sync;

/// The files below a folder, for [`Api::folder`](crate::Api::folder).
///
/// Only a file that has exactly the name that is asked for is found. A link below
/// the folder is not followed, wherever it leads; the folder itself may be one, and
/// may be made to lead to a new release while the server runs. Names that begin
/// with a dot, or mean something else on another system (`\`, `:`), do not exist.
/// A name that ends with `/` is the `index.html` there.
///
/// Browsers ask each time whether a file is still current and get it only if it is
/// not, except for [`immutable_under`](Self::immutable_under).
#[derive(Clone)]
pub struct StaticFolder {
    root: PathBuf,
    immutable: Vec<String>,
    page: Option<String>,
    headers: Option<Arc<SetHeaders>>,
}

impl StaticFolder {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            immutable: Vec::new(),
            page: None,
            headers: None,
        }
    }

    /// Browsers keep the files below this folder, such as `assets`, for a year
    /// without asking again. Only for names that change with the content: nothing
    /// can take back a file that a browser keeps.
    pub fn immutable_under(mut self, folder: &str) -> Self {
        let folder = folder.trim_matches('/');
        self.immutable.push(if folder.is_empty() {
            String::new()
        } else {
            format!("{folder}/")
        });
        self
    }

    /// Set headers by the name of the file, such as `Content-Security-Policy`. It
    /// is the name below the folder, `docs/index.html`, also when a browser asked
    /// for `docs/`. What is set here goes before the headers of the folder.
    pub fn headers(mut self, set: impl Fn(&str, &mut HeaderMap) + Send + Sync + 'static) -> Self {
        self.headers = Some(Arc::new(set));
        self
    }

    /// The answer when a browser opens a page that does not exist: this file, for
    /// an interface that makes its pages itself. Everything else that does not
    /// exist stays 404, such as a missing script or an unknown path of the API.
    pub fn page_for_unknown(mut self, file: &str) -> Self {
        self.page = Some(file.to_owned());
        self
    }

    /// Before the application serves, not while its routes are only looked at:
    /// the folder may not be built yet then.
    pub(crate) fn check(&self) -> Result<(), AppError> {
        let invalid = |text: String| Err(AppError::Invalid(text));
        // The path belongs to the operator and helps them, not a caller.
        if !self.root.is_dir() {
            return invalid(format!("no such folder: {}", self.root.display()));
        }
        if let Some(page) = &self.page {
            let plain = name(page).filter(|name| name == page);
            if plain.and_then(|name| self.find(&name).ok()).is_none() {
                return invalid(format!("no such file in the folder: {page}"));
            }
        }
        Ok(())
    }

    /// The file with this name, and no other.
    fn find(&self, name: &str) -> io::Result<FileReply> {
        let mut path = std::fs::canonicalize(&self.root)?;
        path.extend(name.split('/'));
        // A link, another spelling of the name or a short name of Windows leads to
        // a path that is not the one that was asked for.
        if std::fs::canonicalize(&path).map_err(round)? != path
            || !std::fs::metadata(&path)?.is_file()
        {
            return Err(io::ErrorKind::NotFound.into());
        }
        let reply = FileReply::read(File::open(&path)?)?;
        Ok(reply.content_type(media::of(Path::new(name))))
    }

    /// `mount` is the path of the folder without a `/` at the end.
    pub(crate) async fn answer(
        self: Arc<Self>,
        mount: &str,
        public: bool,
        uri: &Uri,
        asked: &HeaderMap,
    ) -> Response {
        let below = uri.path().strip_prefix(mount).unwrap_or_default();
        let Some(below) = below.strip_prefix('/') else {
            return with_slash(mount, uri);
        };
        let Some(name) = name(below) else {
            return missing();
        };
        let page = self.page.clone().filter(|_| opens_page(asked));
        let folder = self.clone();
        let found = blocking(move || match (folder.find(&name), page) {
            (Err(_), Some(page)) => Ok((folder.find(&page)?, page, true)),
            (found, _) => Ok((found?, name, false)),
        });
        let (mut reply, name, instead) = match found.await {
            Ok(found) => found,
            Err(error) if error.status() == StatusCode::NOT_FOUND => return missing(),
            Err(error) => return error.into_response(),
        };
        let mut headers = HeaderMap::new();
        let immutable = !instead && self.immutable.iter().any(|it| name.starts_with(it));
        let cache = match (immutable, public) {
            (true, true) => "public, max-age=31536000, immutable",
            (true, false) => "private, max-age=31536000, immutable",
            (false, true) => "no-cache",
            (false, false) => "private, no-cache",
        };
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
        if instead {
            let vary = HeaderValue::from_static("accept, sec-fetch-mode");
            headers.insert(header::VARY, vary);
        }
        if let Some(set) = &self.headers {
            set(&name, &mut headers);
            if let Some(content_type) = headers.remove(header::CONTENT_TYPE) {
                reply = reply.content_type(content_type);
            }
        }
        (headers, reply).into_response()
    }
}

/// Links that lead to each other lead to no file.
fn round(error: io::Error) -> io::Error {
    const LOOP: i32 = if cfg!(any(target_os = "linux", target_os = "android")) {
        40
    } else {
        62
    };
    if cfg!(unix) && error.raw_os_error() == Some(LOOP) {
        return io::ErrorKind::NotFound.into();
    }
    error
}

/// What links of the page `/app` name would be looked for next to it, not below.
fn with_slash(mount: &str, uri: &Uri) -> Response {
    let last = mount.rsplit('/').next().unwrap_or_default();
    // Relative, so that a proxy may have the server under another path.
    let mut location = format!("{last}/");
    if let Some(query) = uri.query() {
        location.push('?');
        location.push_str(query);
    }
    let Ok(location) = HeaderValue::from_str(&location) else {
        return missing();
    };
    (
        StatusCode::TEMPORARY_REDIRECT,
        [(header::LOCATION, location)],
    )
        .into_response()
}

/// The same as for a path nobody knows. A cache must not keep it: the file may
/// arrive a moment later with the rest of a release.
fn missing() -> Response {
    let no_store = HeaderValue::from_static("no-store");
    ([(header::CACHE_CONTROL, no_store)], crate::app::not_found()).into_response()
}

/// Whether a browser shows the answer as a page, rather than using it in one.
fn opens_page(headers: &HeaderMap) -> bool {
    match headers.get("sec-fetch-mode") {
        Some(mode) => mode == "navigate",
        None => headers.get_all(header::ACCEPT).iter().any(|accept| {
            let accept = accept.to_str().unwrap_or_default();
            accept.to_ascii_lowercase().contains("text/html")
        }),
    }
}

/// The name of a file below the folder, if the path can be one.
fn name(path: &str) -> Option<String> {
    let mut name = String::with_capacity(path.len());
    let mut segments = path.split('/').peekable();
    while let Some(segment) = segments.next() {
        if segment.is_empty() && segments.peek().is_none() {
            name.push_str(INDEX);
            break;
        }
        // Each by itself: a `%2F` is not a border between two folders.
        let segment = decode(segment)?;
        let forbidden = |it: char| matches!(it, '/' | '\\' | ':') || it.is_control();
        if segment.is_empty() || segment.starts_with('.') || segment.contains(forbidden) {
            return None;
        }
        name.push_str(&segment);
        if segments.peek().is_some() {
            name.push('/');
        }
    }
    Some(name)
}

fn decode(text: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(text.len());
    let mut rest = text.bytes();
    while let Some(byte) = rest.next() {
        let byte = if byte == b'%' {
            let mut digit = || char::from(rest.next()?).to_digit(16);
            u8::try_from(digit()? * 16 + digit()?).ok()?
        } else {
            byte
        };
        bytes.push(byte);
    }
    String::from_utf8(bytes).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_is_a_name_or_nothing() {
        for (path, expected) in [
            ("", "index.html"),
            ("docs/", "docs/index.html"),
            ("assets/a%20b.js", "assets/a b.js"),
            ("gr%C3%BC%C3%9Fe.html", "grüße.html"),
            ("a..b/c.", "a..b/c."),
        ] {
            assert_eq!(name(path).as_deref(), Some(expected), "{path}");
        }
        for path in [
            "/",
            "//etc/passwd",
            "a//b",
            "..",
            "../x",
            "a/../b",
            "%2e%2e/x",
            ".%2e/x",
            "..%2fx",
            "a%2fb",
            "a%5cb",
            "..\\x",
            "C:/x",
            "x::$DATA",
            ".env",
            "a/.git/config",
            "%2eenv",
            "a%00.js",
            "a%0d%0ab",
            "a%",
            "a%2",
            "a%zz",
            "a%+1",
            "%ff",
            "%c0%ae%c0%ae/x",
        ] {
            assert_eq!(name(path), None, "{path}");
        }
    }
}
