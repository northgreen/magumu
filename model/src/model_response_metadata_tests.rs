//! 生成响应头验证诊断摘要边界及原数值解析契约。
use super::*;
use proptest::prelude::*;
use reqwest::header::HeaderValue;

fn headers_with_id(raw: &str) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert("x-request-id", HeaderValue::from_str(raw).unwrap());
    headers
}

fn expected_digest(raw: &str) -> String {
    let redacted = crate::credentials::redact(raw);
    format!("sha256:{:x}", Sha256::digest(redacted.as_bytes()))
}

proptest! {
    #[test]
    fn valid_ids_expose_only_stable_full_digests(
        raw in "[A-Za-z0-9_.-]{1,128}",
    ) {
        let headers = headers_with_id(&raw);
        let first = ResponseMetadata::parse(&headers).request_id.unwrap();
        let second = ResponseMetadata::parse(&headers).request_id.unwrap();
        prop_assert_eq!(&first, &second);
        prop_assert_ne!(&first, &raw);
        prop_assert_eq!(&first, &expected_digest(&raw));
        prop_assert_eq!(first.len(), 71);
        prop_assert!(first.starts_with("sha256:"));
        prop_assert!(
            first[7..].bytes().all(|byte| {
                byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)
            }),
            "摘要须为小写十六进制",
        );
        if raw.len() > 64 {
            prop_assert!(!first.contains(&raw));
        }
    }

    #[test]
    fn duplicate_ids_are_ignored(
        first in "[A-Za-z0-9_.-]{1,128}",
        second in "[A-Za-z0-9_.-]{1,128}",
    ) {
        let mut headers = headers_with_id(&first);
        headers.append("x-request-id", second.parse().unwrap());
        prop_assert!(ResponseMetadata::parse(&headers).request_id.is_none());
    }

    #[test]
    fn invalid_ascii_ids_are_ignored(
        prefix in "[A-Za-z0-9_.-]{0,60}",
        invalid in prop::sample::select(vec![b' ', b'/', b':', b'!', b'\t']),
        suffix in "[A-Za-z0-9_.-]{0,60}",
    ) {
        let raw = format!("{prefix}{}{suffix}", char::from(invalid));
        let headers = headers_with_id(&raw);
        prop_assert!(ResponseMetadata::parse(&headers).request_id.is_none());
    }

    #[test]
    fn overlong_ids_are_ignored(raw in "[A-Za-z0-9_.-]{129,256}") {
        let headers = headers_with_id(&raw);
        prop_assert!(ResponseMetadata::parse(&headers).request_id.is_none());
    }

    #[test]
    fn non_ascii_ids_are_ignored(bytes in prop::collection::vec(
        128_u8..=255, 1..=128,
    )) {
        let mut headers = HeaderMap::new();
        headers.insert(
            "x-request-id",
            HeaderValue::from_bytes(&bytes).unwrap(),
        );
        prop_assert!(ResponseMetadata::parse(&headers).request_id.is_none());
    }

    #[test]
    fn exact_maximum_length_is_accepted(raw in "[A-Za-z0-9_.-]{128}") {
        let headers = headers_with_id(&raw);
        let id = ResponseMetadata::parse(&headers).request_id;
        prop_assert_eq!(id, Some(expected_digest(&raw)));
    }

    #[test]
    fn numeric_metadata_preserves_values_and_limits(
        raw in "[A-Za-z0-9_.-]{1,128}",
        count in any::<u64>(),
        seconds in 0_u64..=86400,
        milliseconds in 0_u64..=86_400_000,
    ) {
        let mut headers = headers_with_id(&raw);
        for name in [
            "x-ratelimit-remaining-requests", "x-ratelimit-limit-requests",
            "x-ratelimit-remaining-tokens", "x-ratelimit-limit-tokens",
        ] {
            headers.insert(name, count.to_string().parse().unwrap());
        }
        headers.insert("retry-after", seconds.to_string().parse().unwrap());
        for name in ["x-ratelimit-reset-requests", "x-ratelimit-reset-tokens"] {
            let reset = format!("{milliseconds}ms");
            headers.insert(name, reset.parse().unwrap());
        }
        let metadata = ResponseMetadata::parse(&headers);
        prop_assert_eq!(metadata.remaining_requests, Some(count));
        prop_assert_eq!(metadata.limit_requests, Some(count));
        prop_assert_eq!(metadata.remaining_tokens, Some(count));
        prop_assert_eq!(metadata.limit_tokens, Some(count));
        prop_assert_eq!(metadata.retry_after_ms, Some(seconds * 1000));
        prop_assert_eq!(metadata.retry_after_unix_seconds, None);
        prop_assert_eq!(metadata.reset_requests_ms, Some(milliseconds));
        prop_assert_eq!(metadata.reset_tokens_ms, Some(milliseconds));
        headers.insert("retry-after", "86401".parse().unwrap());
        headers.insert("x-ratelimit-reset-tokens", "24h1ms".parse().unwrap());
        let rejected = ResponseMetadata::parse(&headers);
        prop_assert_eq!(rejected.retry_after_ms, None);
        prop_assert_eq!(rejected.reset_tokens_ms, None);
    }
}

#[test]
fn missing_and_empty_ids_are_ignored() {
    assert!(
        ResponseMetadata::parse(&HeaderMap::new())
            .request_id
            .is_none()
    );
    assert!(
        ResponseMetadata::parse(&headers_with_id(""))
            .request_id
            .is_none()
    );
}

#[test]
fn registered_credentials_are_redacted_before_hashing() {
    let directory = tempfile::tempdir().unwrap();
    let unique = directory.path().file_name().unwrap().to_str().unwrap();
    let secret = format!("metadata-credential-{unique}");
    let source = crate::credentials::CredentialSource::Literal(secret.clone());
    crate::credentials::protect_source(Some(&source)).unwrap();
    let raw = format!("prefix-{secret}-suffix");
    let metadata = ResponseMetadata::parse(&headers_with_id(&raw));
    let redacted =
        format!("sha256:{:x}", Sha256::digest(b"prefix-[REDACTED]-suffix"),);
    assert_eq!(metadata.request_id.as_deref(), Some(redacted.as_str()));
    assert_ne!(
        redacted,
        format!("sha256:{:x}", Sha256::digest(raw.as_bytes()))
    );
    assert!(!redacted.contains(&secret));
}
