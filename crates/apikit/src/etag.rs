//! Entity tags as conditions of requests name them.
use axum::http::{HeaderMap, HeaderName};

/// What a condition names.
pub(crate) enum Tags<'a> {
    Any,
    /// With quotes, without `W/`.
    These(Vec<&'a [u8]>),
}

/// `None` when the header is missing or malformed. A comparison that is `strong`
/// never matches a weak tag, so those are left out.
pub(crate) fn entity_tags(headers: &HeaderMap, name: HeaderName, strong: bool) -> Option<Tags<'_>> {
    let mut tags = Vec::new();
    let mut any = false;
    let mut weak = false;
    let mut found = false;
    for value in headers.get_all(name).iter() {
        if any {
            return None;
        }
        found = true;
        let mut input = value.as_bytes();
        while !input.is_empty() {
            input = trim_ascii(input);
            if input == b"*" {
                any = true;
                break;
            }
            if any {
                return None;
            }
            let start = input;
            if input.starts_with(b"W/") {
                input = &input[2..];
            }
            if input.first() != Some(&b'"') {
                return None;
            }
            let end = input[1..].iter().position(|byte| *byte == b'"')? + 1;
            let tag_len = end + 1;
            let consumed = start.len() - input.len() + tag_len;
            let tag = entity_tag(&start[..consumed])?;
            weak |= start.starts_with(b"W/");
            if !(strong && start.starts_with(b"W/")) {
                tags.push(tag);
            }
            input = trim_ascii(&input[tag_len..]);
            if input.is_empty() {
                break;
            }
            if input.first() != Some(&b',') {
                return None;
            }
            input = &input[1..];
            if trim_ascii(input).is_empty() {
                return None;
            }
        }
    }
    if !found || (any && (weak || !tags.is_empty())) {
        None
    } else if any {
        Some(Tags::Any)
    } else if tags.is_empty() && !weak {
        None
    } else {
        Some(Tags::These(tags))
    }
}

/// The tag without `W/`, if it is one.
pub(crate) fn entity_tag(mut input: &[u8]) -> Option<&[u8]> {
    if input.starts_with(b"W/") {
        input = &input[2..];
    }
    if input.len() < 2 || input.first() != Some(&b'"') || input.last() != Some(&b'"') {
        return None;
    }
    input[1..input.len() - 1]
        .iter()
        .all(|byte| *byte == 0x21 || (0x23..=0x7e).contains(byte) || *byte >= 0x80)
        .then_some(input)
}

fn trim_ascii(mut input: &[u8]) -> &[u8] {
    while input
        .first()
        .is_some_and(|byte| matches!(byte, b' ' | b'\t'))
    {
        input = &input[1..];
    }
    while input
        .last()
        .is_some_and(|byte| matches!(byte, b' ' | b'\t'))
    {
        input = &input[..input.len() - 1];
    }
    input
}
