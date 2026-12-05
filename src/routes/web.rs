use laravel::auth::Authenticate;
use laravel::http::middleware::Throttle;
use laravel::prelude::*;

use crate::http::handlers::{accounts, auth, invitations, periods, reference, transactions, welcome, workspaces};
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

            // Core accounting engine (Phase 2)
            route.get("/transactions", transactions::index);
            route.post("/transactions", transactions::store);
            route.get("/transactions/{id}", transactions::show);
            route.put("/transactions/{id}", transactions::update);
            route.delete("/transactions/{id}", transactions::destroy);
            route.post("/transactions/{id}/post", transactions::post);
            route.post("/transactions/{id}/void", transactions::void);
            route.post("/transactions/{id}/amend", transactions::amend);

            route.get("/accounts", accounts::index);
            route.post("/accounts", accounts::store);
            route.put("/accounts/{id}", accounts::update);
            route.delete("/accounts/{id}", accounts::destroy);

            route.get("/category-mappings", accounts::mappings_index);
            route.put("/category-mappings/{id}", accounts::mappings_update);

            route.post("/periods/close", periods::close);
            route.post("/periods/reopen", periods::reopen);

            route.get("/parties", reference::parties_index);
            route.post("/parties", reference::parties_store);
            route.get("/dimensions", reference::dimensions_index);
            route.post("/dimensions", reference::dimensions_store);
            route.get("/exchange-rates", reference::exchange_rates_index);
            route.post("/exchange-rates", reference::exchange_rates_store);
        });
}
