use laravel::http::{Request, StatusCode, header};
use serde::de::DeserializeOwned;
use serde_json::Value;

pub(crate) const JSON_CONTENT_TYPE_MESSAGE: &str = "JSON request bodies require Content-Type: application/json";

pub(crate) fn media_type(request: &Request) -> Option<String> {
    request
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .map(|value| value.trim().to_ascii_lowercase())
        .filter(|value| !value.is_empty())
}

pub(crate) fn is_json_media_type(media_type: &str) -> bool {
    media_type == "application/json" || media_type.ends_with("+json")
}

pub(crate) fn is_form_media_type(media_type: &str) -> bool {
    media_type == "application/x-www-form-urlencoded"
}

pub(crate) fn is_multipart_media_type(media_type: &str) -> bool {
    media_type == "multipart/form-data"
}

pub(crate) fn is_supported_body_media_type(media_type: &str) -> bool {
    is_json_media_type(media_type) || is_form_media_type(media_type) || is_multipart_media_type(media_type)
}

pub(crate) fn declares_body(request: &Request) -> bool {
    request
        .headers()
        .get(header::CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<u64>().ok())
        .is_some_and(|length| length > 0)
        || request.headers().contains_key(header::TRANSFER_ENCODING)
}

pub(crate) fn require_json_content_type(request: &Request) -> laravel::Result<()> {
    if media_type(request).is_some_and(|media_type| is_json_media_type(&media_type)) {
        return Ok(());
    }

    laravel::abort!(StatusCode::UNSUPPORTED_MEDIA_TYPE, "{JSON_CONTENT_TYPE_MESSAGE}");
}

pub(crate) fn parse_json<T: DeserializeOwned>(request: &Request) -> laravel::Result<T> {
    require_json_content_type(request)?;
    let raw: Value = request.json()?;
    match serde_json::from_value(raw) {
        Ok(value) => Ok(value),
        Err(error) => laravel::abort!(422, "Invalid request payload: {error}"),
    }
}
