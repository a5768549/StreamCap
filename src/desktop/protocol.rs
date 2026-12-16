use std::borrow::Cow;

use super::assets::lookup;
use wry::http::{Method, Request, Response, Uri};

// Wry rewrites the scheme to HTTPS for WebView2, then undoes the rewrite
// for custom protocol requests only. Navigation and IPC use DOCUMENT_URL.
pub const START_URL: &str = "streamcap://localhost/index.html";
pub const DOCUMENT_URL: &str = "https://streamcap.localhost/index.html";

const CSP: &str = concat!(
    "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self'; ",
    "font-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'"
);

fn resource(uri: &Uri) -> Option<(&'static str, &'static [u8])> {
    if uri.scheme_str()? != "streamcap" || uri.authority()?.as_str() != "localhost" {
        return None;
    }
    lookup(uri.path())
}

pub fn serve(request: Request<Vec<u8>>) -> Response<Cow<'static, [u8]>> {
    let (status, mime, bytes) = match (request.method(), resource(request.uri())) {
        (&Method::GET, Some((mime, bytes))) => (200, mime, bytes),
        _ => (404, "text/plain", &b"Not found"[..]),
    };
    Response::builder()
        .status(status)
        .header("Content-Type", mime)
        .header("Content-Security-Policy", CSP)
        .header("X-Content-Type-Options", "nosniff")
        .header("Cache-Control", "no-store")
        .body(Cow::Borrowed(bytes))
        .expect("static protocol response headers")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fetch(method: Method, uri: &str) -> Response<Cow<'static, [u8]>> {
        serve(
            Request::builder()
                .method(method)
                .uri(uri)
                .body(vec![])
                .unwrap(),
        )
    }

    #[test]
    fn embedded_ui_and_versioned_fonts_are_served() {
        for file in [
            "index.html",
            "styles.css",
            "app.js",
            "assets/logo.png",
            "assets/mdi/css/materialdesignicons.min.css",
            "assets/mdi/fonts/materialdesignicons-webfont.woff2?v=7.4.47",
            "assets/platforms/douyin.svg",
            "assets/platforms/bilibili.svg",
            "assets/platforms/kuaishou.svg",
        ] {
            let response = fetch(Method::GET, &format!("streamcap://localhost/{file}"));
            assert_eq!(response.status(), 200, "{file}");
            assert!(!response.body().is_empty());
            assert_eq!(response.headers()["Content-Security-Policy"], CSP);
        }
    }

    #[test]
    fn protocol_is_not_a_local_file_server() {
        for uri in [
            "streamcap://localhost.evil/index.html",
            "streamcap://evil@localhost/index.html",
            "streamcap://localhost:80/index.html",
            "file://localhost/C:/Windows/win.ini",
            "streamcap://localhost/api.py",
            "streamcap://localhost/assets/../index.html",
            "streamcap://localhost/assets/%2e%2e/secret.png",
            "streamcap://localhost/assets/other.js",
        ] {
            assert_eq!(fetch(Method::GET, uri).status(), 404, "{uri}");
        }
        assert_eq!(fetch(Method::POST, START_URL).status(), 404);
    }
}
