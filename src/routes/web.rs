use laravel::auth::Authenticate;
use laravel::http::middleware::Throttle;
use laravel::prelude::*;

use crate::http::handlers::{auth, invitations, welcome, workspaces};
use crate::http::middleware::resolve_workspace;

pub fn routes(route: &mut Router) {
    route.get("/", welcome::show);

    route.prefix("/auth").group(|route| {
        route
            .post("/register", auth::register)
            .middleware(Throttle::per_minute(10).bucket("auth-register"));
        route
            .post("/login", auth::login)
            .middleware(Throttle::per_minute(10).bucket("auth-login"));
        route.post("/logout", auth::logout);
        route
            .post("/otp/request", auth::request_otp)
            .middleware(Throttle::per_minute(5).bucket("auth-otp-request"));
        route
            .post("/otp/verify", auth::verify_otp)
            .middleware(Throttle::per_minute(10).bucket("auth-otp-verify"));
        route.get("/me", auth::me).middleware(Authenticate);
    });

    route.get("/invitations/{token}", invitations::show);
    route
        .post("/invitations/{token}/accept", invitations::accept)
        .middleware(Authenticate);

    route.middleware(Authenticate).group(|route| {
        route.get("/workspaces", workspaces::index);
        route.post("/workspaces", workspaces::store);
    });

    route
        .prefix("/w/{slug}")
        .middleware(Authenticate)
        .middleware(resolve_workspace)
        .group(|route| {
            route.get("/", workspaces::show);
            route.get("/members", workspaces::members_index);
            route.patch("/members/{member_id}", workspaces::members_update_role);
            route.delete("/members/{member_id}", workspaces::members_destroy);
            route.post("/invitations", invitations::store);
        });
}
