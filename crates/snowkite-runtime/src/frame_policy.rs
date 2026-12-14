use snowkite_io::HttpResponse;
use url::{Origin, Url};

pub(crate) fn allows_url(url: &Url, origin: &Origin) -> bool {
    matches!(url.scheme(), "http" | "https") && url.origin() == *origin
}

pub(crate) fn allows_document(response: &HttpResponse) -> bool {
    response.is_success()
        && response
            .mime_type()
            .is_none_or(|mime| mime.eq_ignore_ascii_case("text/html"))
        && !has_embedding_restriction(response)
}

fn has_embedding_restriction(response: &HttpResponse) -> bool {
    // Leave policy-bearing child documents unexposed until the frame policy
    // evaluator is wired in. SAMEORIGIN is satisfied by the redirect walk.
    response.headers.iter().any(|(name, value)| {
        if name.eq_ignore_ascii_case("x-frame-options") {
            return !value.trim().eq_ignore_ascii_case("sameorigin");
        }
        name.eq_ignore_ascii_case("content-security-policy")
            && value.split([';', ',']).any(|directive| {
                directive
                    .split_ascii_whitespace()
                    .next()
                    .is_some_and(|name| {
                        name.eq_ignore_ascii_case("frame-ancestors")
                            || name.eq_ignore_ascii_case("sandbox")
                    })
            })
    })
}
