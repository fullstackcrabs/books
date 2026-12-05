use laravel::auth::Auth;
use laravel::db;
use laravel::hash::{self, Password};
use laravel::http::{IntoResponse, Json, Response, StatusCode};
use laravel::inertia::{Inertia, props};
use laravel::mail;
use laravel::model::create;
use laravel::str;
use laravel::time::Timestamp;
use laravel::validation::{Valid, Validate};
use rand::RngExt;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::mail::EmailOtpMailable;
use crate::models::User;

const OTP_TTL_MINUTES: i64 = 10;

#[derive(Deserialize, Validate)]
#[validate(anyone)]
pub struct RegisterInput {
    #[validate(required, max_length(120))]
    pub name: String,
    #[transform(lowercase)]
    #[validate(required, email, unique(User::email))]
    pub email: String,
    #[validate(required, min_length(8))]
    pub password: Password,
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
}

#[derive(Serialize)]
struct AuthUserResponse {
    id: u64,
    name: String,
    email: String,
}

pub async fn show_login(inertia: Inertia) -> laravel::Result<Response> {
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

pub async fn show_register(inertia: Inertia) -> laravel::Result<Response> {
    Ok(inertia.render("Auth/Register", props! {}).into_response())
}

pub async fn register(
    auth: Auth<User>,
    Valid(input): Valid<RegisterInput>,
) -> laravel::Result<(StatusCode, Json<Value>)> {
    let user = create!(User {
        name: &input.name,
        email: &input.email,
        password: &input.password,
    })
    .await?;

    auth.login(&user).await?;

    Ok((
        StatusCode::CREATED,
        Json(json!({
            "user": AuthUserResponse {
                id: user.id,
                name: user.name,
                email: user.email,
            }
        })),
    ))
}

pub async fn login(auth: Auth<User>, Valid(input): Valid<LoginInput>) -> laravel::Result<Json<Value>> {
    auth.attempt(&input.email, &input.password)
        .remember(input.remember)
        .await?;

    let user = auth
        .user()
        .await?
        .ok_or_else(|| laravel::Error::msg("Authenticated user missing after login"))?;

    Ok(Json(json!({
        "user": AuthUserResponse {
            id: user.id,
            name: user.name,
            email: user.email,
        }
    })))
}

pub async fn logout(auth: Auth<User>) -> laravel::Result<Json<Value>> {
    auth.logout().await?;
    Ok(Json(json!({ "ok": true })))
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

pub async fn request_otp(Valid(input): Valid<OtpRequestInput>) -> laravel::Result<Json<Value>> {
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

    Ok(Json(json!({
        "sent": true,
        "expires_in_minutes": OTP_TTL_MINUTES
    })))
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

pub async fn verify_otp(auth: Auth<User>, Valid(input): Valid<OtpVerifyInput>) -> laravel::Result<Json<Value>> {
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

    Ok(Json(json!({
        "user": AuthUserResponse {
            id: user.id,
            name: user.name,
            email: user.email,
        }
    })))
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
