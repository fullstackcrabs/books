use laravel::auth::{Auth, Authenticated};
use laravel::db;
use laravel::hash::{self, Password};
use laravel::http::{IntoResponse, Json, Request, Response, StatusCode, header};
use laravel::inertia::{Inertia, props};
use laravel::mail;
use laravel::model::create;
use laravel::prelude::Query;
use laravel::str;
use laravel::time::Timestamp;
use laravel::validation::{ValidRequest, Validate};
use rand::RngExt;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::mail::EmailOtpMailable;
use crate::models::User;
use crate::tenancy::with_admin_context;

const OTP_TTL_MINUTES: i64 = 10;

#[laravel::query]
pub struct AuthPageQuery {
    #[serde(default)]
    pub redirect: Option<String>,
}

#[derive(Deserialize, Validate)]
#[validate(anyone)]
pub struct RegisterInput {
    #[validate(required, max_length(120))]
    pub name: String,
    #[transform(lowercase)]
    #[validate(required, email, unique(User::email))]
    pub email: String,
    #[validate(required, min_length(8), confirmed)]
    pub password: Password,
    #[serde(default)]
    pub redirect: Option<String>,
}

#[derive(Deserialize, Validate)]
#[validate(anyone)]
pub struct LoginInput {
    #[transform(lowercase)]
    #[validate(required, email)]
    pub email: String,
    #[validate(required)]
    pub password: Password,
    #[serde(default)]
    pub remember: bool,
    #[serde(default)]
    pub redirect: Option<String>,
}

#[derive(Deserialize, Validate)]
#[validate(anyone)]
pub struct OtpRequestInput {
    #[transform(lowercase)]
    #[validate(required, email)]
    pub email: String,
}

#[derive(Deserialize, Validate)]
#[validate(anyone)]
pub struct OtpVerifyInput {
    #[transform(lowercase)]
    #[validate(required, email)]
    pub email: String,
    #[validate(required, min_length(6), max_length(6))]
    pub code: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub redirect: Option<String>,
}

#[derive(Serialize)]
struct AuthUserResponse {
    id: u64,
    name: String,
    email: String,
}

fn sanitize_redirect(raw: Option<&str>) -> Option<String> {
    let trimmed = raw?.trim();
    if trimmed.starts_with('/')
        && !trimmed.starts_with("//")
        && !trimmed.contains('\\')
        && !trimmed.chars().any(|c| c.is_control())
    {
        Some(trimmed.to_string())
    } else {
        None
    }
}

fn stash_redirect(request: &Request, redirect: Option<&str>) {
    if let Some(safe) = sanitize_redirect(redirect)
        && let Ok(session) = request.session()
    {
        session.put("auth.redirect", safe);
    }
}

fn take_redirect(request: &Request, explicit: Option<&str>) -> Option<String> {
    if let Some(safe) = sanitize_redirect(explicit) {
        if let Ok(session) = request.session() {
            session.forget("auth.redirect");
        }
        return Some(safe);
    }
    let session = request.session().ok()?;
    let stored: Option<String> = session.get("auth.redirect");
    session.forget("auth.redirect");
    sanitize_redirect(stored.as_deref())
}

pub async fn show_login(
    inertia: Inertia,
    Query(q): Query<AuthPageQuery>,
    request: Request,
) -> laravel::Result<Response> {
    stash_redirect(&request, q.redirect.as_deref());
    Ok(inertia
        .render(
            "Auth/Login",
            props! {
                status => Value::Null,
                otpSent => false,
                otpEmail => "",
                initialTab => "password",
            },
        )
        .into_response())
}

pub async fn show_register(
    inertia: Inertia,
    Query(q): Query<AuthPageQuery>,
    request: Request,
) -> laravel::Result<Response> {
    stash_redirect(&request, q.redirect.as_deref());
    Ok(inertia.render("Auth/Register", props! {}).into_response())
}

#[laravel::auth::page(home)]
pub async fn home(Authenticated(user): Authenticated<User>) -> laravel::Result<Response> {
    Ok(see_other(post_auth_destination(user.id as i64).await?))
}

fn see_other(location: impl Into<String>) -> Response {
    (StatusCode::SEE_OTHER, [(header::LOCATION, location.into())]).into_response()
}

async fn post_auth_destination(user_id: i64) -> laravel::Result<String> {
    let first_slug: Option<String> = with_admin_context(async move || {
        db::query!(
            "SELECT w.slug
             FROM workspaces w
             INNER JOIN workspace_members wm ON wm.workspace_id = w.id
             WHERE wm.user_id = {user_id}
             ORDER BY w.created_at ASC
             LIMIT 1"
        )
        .scalar()
        .await
    })
    .await?;

    Ok(match first_slug {
        Some(slug) => format!("/w/{slug}"),
        None => "/workspaces/create".to_string(),
    })
}

pub async fn register(auth: Auth<User>, input: ValidRequest<RegisterInput>) -> laravel::Result<Response> {
    let is_inertia = input.request().headers().contains_key("x-inertia");
    let user = create!(User {
        name: &input.name,
        email: &input.email,
        password: &input.password,
    })
    .await?;

    auth.login(&user).await?;

    if is_inertia {
        let dest = take_redirect(input.request(), input.redirect.as_deref())
            .unwrap_or_else(|| "/workspaces/create".to_string());
        return Ok(see_other(dest));
    }

    Ok((
        StatusCode::CREATED,
        Json(json!({
            "user": AuthUserResponse {
                id: user.id,
                name: user.name,
                email: user.email,
            }
        })),
    )
        .into_response())
}

pub async fn login(auth: Auth<User>, input: ValidRequest<LoginInput>) -> laravel::Result<Response> {
    let is_inertia = input.request().headers().contains_key("x-inertia");
    auth.attempt(&input.email, &input.password)
        .remember(input.remember)
        .await?;

    let user = auth
        .user()
        .await?
        .ok_or_else(|| laravel::Error::msg("Authenticated user missing after login"))?;

    if is_inertia {
        let dest = match take_redirect(input.request(), input.redirect.as_deref()) {
            Some(path) => path,
            None => post_auth_destination(user.id as i64).await?,
        };
        return Ok(see_other(dest));
    }

    Ok(Json(json!({
        "user": AuthUserResponse {
            id: user.id,
            name: user.name,
            email: user.email,
        }
    }))
    .into_response())
}

pub async fn logout(auth: Auth<User>, request: Request) -> laravel::Result<Response> {
    let is_inertia = request.headers().contains_key("x-inertia");
    auth.logout().await?;
    if is_inertia {
        return Ok(see_other("/login"));
    }
    Ok(Json(json!({ "ok": true })).into_response())
}

pub async fn me(auth: Auth<User>) -> laravel::Result<Json<Value>> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };

    Ok(Json(json!({
        "user": AuthUserResponse {
            id: user.id,
            name: user.name,
            email: user.email,
        }
    })))
}

pub async fn request_otp(inertia: Inertia, input: ValidRequest<OtpRequestInput>) -> laravel::Result<Response> {
    let is_inertia = input.request().headers().contains_key("x-inertia");
    let email = input.email.trim().to_lowercase();
    let code = generate_six_digit_otp();
    let code_hash = sha256_hex(&format!("{email}:{code}"));

    let user_id: Option<i64> = db::query!("SELECT id FROM users WHERE email = {email}")
        .scalar()
        .await?;

    db::query!(
        "UPDATE email_otp_codes
         SET consumed_at = now()
         WHERE email = {email} AND consumed_at IS NULL"
    )
    .update()
    .await?;

    let id = str::uuid();
    db::query!(
        "INSERT INTO email_otp_codes (id, email, user_id, code_hash, expires_at)
         VALUES ({id}, {email}, {user_id}, {code_hash}, now() + INTERVAL '10 minutes')"
    )
    .insert()
    .await?;

    let mailable = EmailOtpMailable {
        code,
        expires_in_minutes: OTP_TTL_MINUTES,
    };
    mail::to(&email).send(mailable).await?;

    if is_inertia {
        return Ok(inertia
            .render(
                "Auth/Login",
                props! {
                    status => format!("We sent a 6-digit code to {email}."),
                    otpSent => true,
                    otpEmail => email,
                    initialTab => "otp",
                },
            )
            .into_response());
    }

    Ok(Json(json!({
        "sent": true,
        "expires_in_minutes": OTP_TTL_MINUTES
    }))
    .into_response())
}

#[derive(laravel::db::FromRow)]
struct OtpLookupRow {
    id: laravel::str::Uuid,
    code_hash: String,
    attempts: i32,
    max_attempts: i32,
    is_expired: bool,
    consumed_at: Option<Timestamp>,
}

pub async fn verify_otp(auth: Auth<User>, input: ValidRequest<OtpVerifyInput>) -> laravel::Result<Response> {
    let is_inertia = input.request().headers().contains_key("x-inertia");
    let email = input.email.trim().to_lowercase();
    let submitted_hash = sha256_hex(&format!("{email}:{}", input.code.trim()));

    let record: Option<OtpLookupRow> = db::query!(
        "SELECT id, code_hash, attempts, max_attempts,
                (expires_at <= now()) AS is_expired,
                consumed_at
         FROM email_otp_codes
         WHERE email = {email}
         ORDER BY created_at DESC
         LIMIT 1"
    )
    .select_one_as()
    .await?;

    let Some(record) = record else {
        laravel::abort!(422, "Invalid or expired verification code");
    };

    if record.consumed_at.is_some() || record.is_expired || record.attempts >= record.max_attempts {
        laravel::abort!(422, "Invalid or expired verification code");
    }

    let otp_id = record.id;
    if record.code_hash != submitted_hash {
        db::query!("UPDATE email_otp_codes SET attempts = attempts + 1 WHERE id = {otp_id}")
            .update()
            .await?;
        laravel::abort!(422, "Invalid or expired verification code");
    }

    let consumed = db::query!(
        "UPDATE email_otp_codes
         SET consumed_at = now()
         WHERE id = {otp_id} AND consumed_at IS NULL AND expires_at > now()"
    )
    .update()
    .await?;

    if consumed == 0 {
        laravel::abort!(422, "Invalid or expired verification code");
    }

    let user: Option<User> = db::query!(
        "SELECT id, name, email, email_verified_at, password, remember_token, created_at, updated_at
         FROM users
         WHERE email = {email}"
    )
    .select_one_as()
    .await?;

    let user = if let Some(existing) = user {
        let existing_id = existing.id as i64;
        if existing.email_verified_at.is_none() {
            // Invalidate any password or remember token set before mailbox ownership was proved.
            let rotated_pw = hash::make(str::random(32)).await?;
            db::query!(
                "UPDATE users
                 SET email_verified_at = now(),
                     password = {rotated_pw},
                     remember_token = NULL,
                     updated_at = now()
                 WHERE id = {existing_id}"
            )
            .update()
            .await?;
        }
        existing
    } else {
        let display_name = input
            .name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| email.split('@').next().unwrap_or("User").to_string());
        let random_pw = hash::make(str::random(32)).await?;
        db::query!(
            "INSERT INTO users (name, email, email_verified_at, password, created_at, updated_at)
             VALUES ({display_name}, {email}, now(), {random_pw}, now(), now())
             RETURNING id, name, email, email_verified_at, password, remember_token, created_at, updated_at"
        )
        .insert_returning_as::<User>()
        .await?
        .ok_or_else(|| laravel::Error::msg("Failed to create user via OTP"))?
    };

    auth.login(&user).await?;

    if is_inertia {
        let dest = match take_redirect(input.request(), input.redirect.as_deref()) {
            Some(path) => path,
            None => post_auth_destination(user.id as i64).await?,
        };
        return Ok(see_other(dest));
    }

    Ok(Json(json!({
        "user": AuthUserResponse {
            id: user.id,
            name: user.name,
            email: user.email,
        }
    }))
    .into_response())
}

fn generate_six_digit_otp() -> String {
    let mut rng = rand::rng();
    let code: u32 = rng.random_range(0..1_000_000);
    format!("{code:06}")
}

pub fn sha256_hex(input: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(input.as_bytes());
    hex::encode(hasher.finalize())
}
