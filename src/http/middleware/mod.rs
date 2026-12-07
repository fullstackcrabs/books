mod content_negotiation;
mod handle_inertia_requests;
pub mod workspace;

use laravel::http::{Next, middleware};
use laravel::prelude::*;

pub use content_negotiation::negotiate_json_actions;
pub use handle_inertia_requests::HandleInertiaRequests;
pub use workspace::resolve_workspace;

#[middleware]
pub async fn example_middleware(request: Request, next: Next) -> Response {
    next.run(request).await
}
