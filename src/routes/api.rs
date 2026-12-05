use laravel::prelude::*;
use serde_json::json;

use crate::http::handlers::{reports, webhooks};

pub fn routes(route: &mut Router) {
    route.get("/version", async || Json(json!({ "laravel": laravel::VERSION })));
    route.get("/v1/workspaces/{workspace}/tax-summary", reports::api_tax_summary);
    route.post("/webhooks/inbound/{provider}", webhooks::inbound);

    route.fallback(async || laravel::abort(404));
}
