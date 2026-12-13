use snowkite_io::HttpResponse;

pub(crate) fn has_embedding_restriction(response: &HttpResponse) -> bool {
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
