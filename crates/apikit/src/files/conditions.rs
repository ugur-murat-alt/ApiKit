//! What a request asks of a file (RFC 9110, sections 13 and 14).
use super::FileReply;
use crate::etag::{entity_tags, Tags};
use axum::{
    extract::Request,
    http::{header, HeaderMap, HeaderValue, Method},
};
use std::{
    ops::Range,
    time::{Duration, SystemTime},
};

/// The headers that matter, kept while the handler has the request.
pub(crate) struct Asked {
    headers: HeaderMap,
    pub(super) head: bool,
}

#[derive(Debug, PartialEq)]
pub(super) enum Decision {
    Whole,
    Part(Range<u64>),
    NotModified,
    PreconditionFailed,
    Unsatisfiable,
}

impl Asked {
    pub(crate) fn of(request: &Request) -> Self {
        let mut headers = HeaderMap::new();
        for name in [
            header::RANGE,
            header::IF_RANGE,
            header::IF_MATCH,
            header::IF_NONE_MATCH,
            header::IF_MODIFIED_SINCE,
            header::IF_UNMODIFIED_SINCE,
        ] {
            for value in request.headers().get_all(&name) {
                headers.append(name.clone(), value.clone());
            }
        }
        Self {
            headers,
            head: request.method() == Method::HEAD,
        }
    }

    pub(super) fn decide(&self, file: &FileReply) -> Decision {
        let headers = &self.headers;
        let own = file.etag.as_ref().map(HeaderValue::as_bytes);
        let names = |tags| match tags {
            Tags::Any => true,
            Tags::These(tags) => own.is_some_and(|own| tags.contains(&own)),
        };
        let modified = file.modified.map(whole_seconds);
        // Weaker than a tag, so only asked when there is no condition with one.
        let modified_after = |name| {
            let since = date(headers, name)?;
            Some(modified? > since)
        };
        if headers.contains_key(header::IF_MATCH) {
            if !entity_tags(headers, header::IF_MATCH, true).is_some_and(names) {
                return Decision::PreconditionFailed;
            }
        } else if modified_after(header::IF_UNMODIFIED_SINCE) == Some(true) {
            return Decision::PreconditionFailed;
        }
        if headers.contains_key(header::IF_NONE_MATCH) {
            if entity_tags(headers, header::IF_NONE_MATCH, false).is_some_and(names) {
                return Decision::NotModified;
            }
        } else if modified_after(header::IF_MODIFIED_SINCE) == Some(false) {
            return Decision::NotModified;
        }
        if self.head {
            return Decision::Whole;
        }
        let mut ranges = headers.get_all(header::RANGE).iter();
        let (Some(range), None) = (ranges.next(), ranges.next()) else {
            return Decision::Whole;
        };
        // The rest of another version is worth nothing to the client.
        if let Some(version) = headers.get(header::IF_RANGE) {
            let same = if version.as_bytes().ends_with(b"\"") {
                own == Some(version.as_bytes())
            } else {
                modified.is_some() && modified == date(headers, header::IF_RANGE)
            };
            if !same {
                return Decision::Whole;
            }
        }
        part(range.as_bytes(), file.size)
    }
}

/// HTTP dates have no fractions.
fn whole_seconds(time: SystemTime) -> SystemTime {
    let since = time
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default();
    SystemTime::UNIX_EPOCH + Duration::from_secs(since.as_secs())
}

fn date(headers: &HeaderMap, name: header::HeaderName) -> Option<SystemTime> {
    let mut values = headers.get_all(name).iter();
    let (Some(value), None) = (values.next(), values.next()) else {
        return None;
    };
    httpdate::parse_http_date(value.to_str().ok()?).ok()
}

/// A range that is not understood is answered with everything, as is one of
/// several parts, which nobody has to support.
fn part(range: &[u8], size: u64) -> Decision {
    let everything = Decision::Whole;
    let Some((unit, range)) = split(range, b'=') else {
        return everything;
    };
    let Some((first, last)) = split(range, b'-') else {
        return everything;
    };
    if !unit.trim_ascii().eq_ignore_ascii_case(b"bytes") {
        return everything;
    }
    let (first, last) = (first.trim_ascii(), last.trim_ascii());
    match (number(first), number(last)) {
        (Some(first), Some(last)) if first > last => everything,
        (Some(first), _) if first >= size && (last.is_empty() || number(last).is_some()) => {
            Decision::Unsatisfiable
        }
        (Some(first), Some(last)) => Decision::Part(first..last.saturating_add(1).min(size)),
        (Some(first), None) if last.is_empty() => Decision::Part(first..size),
        (None, Some(0)) if first.is_empty() => Decision::Unsatisfiable,
        // Nothing has no last bytes, and no way to say so.
        (None, Some(_)) if first.is_empty() && size == 0 => everything,
        (None, Some(count)) if first.is_empty() => Decision::Part(size.saturating_sub(count)..size),
        _ => everything,
    }
}

fn split(text: &[u8], at: u8) -> Option<(&[u8], &[u8])> {
    let position = text.iter().position(|byte| *byte == at)?;
    Some((&text[..position], &text[position + 1..]))
}

/// Larger than any file is as good as the largest number.
fn number(digits: &[u8]) -> Option<u64> {
    if digits.is_empty() || !digits.iter().all(u8::is_ascii_digit) {
        return None;
    }
    Some(digits.iter().fold(0_u64, |number, digit| {
        number
            .saturating_mul(10)
            .saturating_add(u64::from(digit - b'0'))
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::FileSource;
    use axum::body::{Body, Bytes};

    struct Nothing;

    #[async_trait::async_trait]
    impl FileSource for Nothing {
        async fn read_at(&self, _: u64, _: usize) -> std::io::Result<Bytes> {
            unreachable!()
        }
    }

    const THEN: &str = "Sun, 06 Nov 1994 08:49:37 GMT";
    const LATER: &str = "Sun, 06 Nov 1994 08:49:38 GMT";
    const EARLIER: &str = "Sun, 06 Nov 1994 08:49:36 GMT";

    fn file(size: u64) -> FileReply {
        let written = httpdate::parse_http_date(THEN).unwrap() + Duration::from_millis(700);
        let file = FileReply::from_source(Nothing, size);
        file.etag("v1").unwrap().last_modified(written)
    }

    fn decide(file: &FileReply, method: &str, headers: &[(&str, &str)]) -> Decision {
        let mut request = Request::builder().method(method);
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        Asked::of(&request.body(Body::empty()).unwrap()).decide(file)
    }

    #[test]
    fn a_range_is_a_part_everything_or_nothing() {
        use Decision::*;
        for (range, size, expected) in [
            ("bytes=0-0", 10, Part(0..1)),
            ("bytes=2-4", 10, Part(2..5)),
            ("bytes=2-", 10, Part(2..10)),
            ("bytes=9-", 10, Part(9..10)),
            ("bytes=2-99999999999999999999999", 10, Part(2..10)),
            ("bytes=-3", 10, Part(7..10)),
            ("bytes=-30", 10, Part(0..10)),
            ("Bytes = 2 - 4 ", 10, Part(2..5)),
            ("bytes=10-", 10, Unsatisfiable),
            ("bytes=10-12", 10, Unsatisfiable),
            ("bytes=99999999999999999999999-", 10, Unsatisfiable),
            ("bytes=-0", 10, Unsatisfiable),
            ("bytes=0-", 0, Unsatisfiable),
            ("bytes=-5", 0, Whole),
            ("bytes=4-2", 10, Whole),
            ("bytes=", 10, Whole),
            ("bytes=-", 10, Whole),
            ("bytes=a-b", 10, Whole),
            ("bytes=20-b", 10, Whole),
            ("bytes=+1-2", 10, Whole),
            ("bytes=1-2-3", 10, Whole),
            ("bytes=0-1,4-5", 10, Whole),
            ("lines=0-1", 10, Whole),
            ("0-1", 10, Whole),
        ] {
            let decision = decide(&file(size), "GET", &[("range", range)]);
            assert_eq!(decision, expected, "{range} of {size}");
        }
        let twice = [("range", "bytes=0-1"), ("range", "bytes=0-1")];
        assert_eq!(decide(&file(10), "GET", &twice), Whole);
        assert_eq!(decide(&file(10), "HEAD", &twice[..1]), Whole);
    }

    #[test]
    fn only_the_rest_of_the_same_version_is_sent() {
        use Decision::*;
        let rest = |version| {
            let headers = [("range", "bytes=5-"), ("if-range", version)];
            decide(&file(10), "GET", &headers)
        };
        assert_eq!(rest("\"v1\""), Part(5..10));
        assert_eq!(rest(THEN), Part(5..10));
        for other in ["\"v2\"", "W/\"v1\"", LATER, EARLIER, "v1", "*", ""] {
            assert_eq!(rest(other), Whole, "{other}");
        }
        // Nothing tells the versions of this one apart.
        let unnamed = FileReply::from_source(Nothing, 10);
        for version in ["\"v1\"", THEN, "", "nonsense"] {
            let headers = [("range", "bytes=5-"), ("if-range", version)];
            assert_eq!(decide(&unnamed, "GET", &headers), Whole, "{version}");
        }
    }

    #[test]
    fn conditions_are_asked_in_their_order() {
        use Decision::*;
        for (headers, expected) in [
            (vec![("if-none-match", "\"v1\"")], NotModified),
            (vec![("if-none-match", "\"v0\", W/\"v1\"")], NotModified),
            (vec![("if-none-match", "*")], NotModified),
            (vec![("if-none-match", "\"v2\"")], Whole),
            (vec![("if-none-match", "v1")], Whole),
            (vec![("if-modified-since", THEN)], NotModified),
            (vec![("if-modified-since", LATER)], NotModified),
            (vec![("if-modified-since", EARLIER)], Whole),
            (vec![("if-modified-since", "yesterday")], Whole),
            // The tag knows better.
            (
                vec![("if-none-match", "\"v2\""), ("if-modified-since", LATER)],
                Whole,
            ),
            (vec![("if-match", "\"v1\"")], Whole),
            (vec![("if-match", "*")], Whole),
            (vec![("if-match", "W/\"v1\"")], PreconditionFailed),
            (vec![("if-match", "\"v2\"")], PreconditionFailed),
            (vec![("if-match", "nonsense")], PreconditionFailed),
            (vec![("if-unmodified-since", THEN)], Whole),
            (vec![("if-unmodified-since", EARLIER)], PreconditionFailed),
            (
                vec![("if-match", "\"v1\""), ("if-unmodified-since", EARLIER)],
                Whole,
            ),
            (
                vec![("if-match", "\"v2\""), ("if-none-match", "\"v1\"")],
                PreconditionFailed,
            ),
            (
                vec![("range", "bytes=0-1"), ("if-none-match", "\"v1\"")],
                NotModified,
            ),
            (
                vec![("range", "bytes=0-1"), ("if-match", "\"v1\"")],
                Part(0..2),
            ),
        ] {
            assert_eq!(decide(&file(10), "GET", &headers), expected, "{headers:?}");
        }
        let unnamed = FileReply::from_source(Nothing, 10);
        for condition in ["if-none-match", "if-match"] {
            let decision = decide(&unnamed, "GET", &[(condition, "\"v1\"")]);
            assert_eq!(decision == Whole, condition == "if-none-match");
        }
        assert_eq!(
            decide(&unnamed, "GET", &[("if-modified-since", LATER)]),
            Whole
        );
    }
}
