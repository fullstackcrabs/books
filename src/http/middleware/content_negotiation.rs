use laravel::http::{HeaderValue, Json, Method, Next, Request, Response, StatusCode, header, middleware};
use serde_json::json;

use crate::http::json as contract;

fn unsupported_media_type() -> Response {
    Response::new((
        StatusCode::UNSUPPORTED_MEDIA_TYPE,
        Json(json!({
            "message": "Unsupported Content-Type. Use application/json, application/x-www-form-urlencoded, or multipart/form-data."
        })),
    ))
}

fn browser_form_request(request: &Request) -> bool {
    let Some(media_type) = contract::media_type(request) else {
        return false;
    };

    (contract::is_form_media_type(&media_type) || contract::is_multipart_media_type(&media_type)) && !request.ajax()
}

fn machine_action_request(request: &Request) -> bool {
    matches!(
        *request.method(),
        Method::POST | Method::PUT | Method::PATCH | Method::DELETE
    ) && request.header("x-inertia").is_none()
        && !browser_form_request(request)
}

fn incomplete_inertia_action(request: &Request) -> bool {
    matches!(
        *request.method(),
        Method::POST | Method::PUT | Method::PATCH | Method::DELETE
    ) && request.header("x-inertia").is_some()
        && !request.ajax()
}

fn incomplete_inertia() -> Response {
    Response::new((
        StatusCode::BAD_REQUEST,
        Json(json!({
            "message": "X-Inertia action requests require X-Requested-With: XMLHttpRequest."
        })),
    ))
}

/// Gives machine mutating requests endpoint-appropriate JSON errors, including errors raised by
/// outer authentication and workspace-resolution middleware.
#[middleware]
pub async fn normalize_machine_action_json(mut request: Request, next: Next) -> Response {
    if machine_action_request(&request) {
        request
            .headers_mut()
            .insert(header::ACCEPT, HeaderValue::from_static("application/json"));
    }

    next.run(request).await
}

/// Enforces body and Inertia protocol contracts after coarse authentication/authorization.
///
/// Genuine Inertia XHR visits and non-XHR form/multipart browser submissions keep redirects.
/// Incomplete Inertia action headers are rejected so they cannot opt into browser redirects.
/// Bodies with missing or unsupported content types are rejected before validation or handler
/// side effects.
#[middleware]
pub async fn enforce_json_content_contract(request: Request, next: Next) -> Response {
    if incomplete_inertia_action(&request) {
        return incomplete_inertia();
    }

    if let Some(media_type) = contract::media_type(&request) {
        if !contract::is_supported_body_media_type(&media_type) {
            return unsupported_media_type();
        }
    } else if contract::declares_body(&request) {
        return unsupported_media_type();
    }

    let response = next.run(request).await;
    if response.status() == StatusCode::UNSUPPORTED_MEDIA_TYPE {
        return Response::new((
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            Json(json!({ "message": contract::JSON_CONTENT_TYPE_MESSAGE })),
        ));
    }

    response
}
