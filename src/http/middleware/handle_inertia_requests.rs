use laravel::inertia::{self, Props, props};
use laravel::prelude::*;
use serde_json::json;

use crate::tenancy::CurrentWorkspace;

pub struct HandleInertiaRequests;

impl inertia::Middleware for HandleInertiaRequests {
    async fn share(&self, request: &Request) -> laravel::Result<Props> {
        let current_ws = request.extension::<CurrentWorkspace>().cloned();
        let workspace_prop = current_ws.as_ref().map(|cw| {
            json!({
                "id": cw.workspace.id,
                "name": cw.workspace.name,
                "slug": cw.workspace.slug,
                "functional_currency": cw.workspace.functional_currency,
                "timezone": cw.workspace.timezone,
                "role": cw.role,
                "closed_through": cw.workspace.books_closed_through,
            })
        });
        let realtime_prop = current_ws.as_ref().map(|cw| {
            json!({
                "channel": format!("private-workspaces.{}", cw.workspace.id),
            })
        });

        Ok(props! {
            name => laravel::config().app.name.clone(),
            status => request.session().ok().and_then(|session| session.get::<String>("status")),
            workspace => workspace_prop,
            realtime => realtime_prop,
        })
    }

    fn error_page(&self) -> Option<&str> {
        Some("Error")
    }
}
