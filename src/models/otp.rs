use laravel::model::model;
use laravel::str::Uuid;
use laravel::time::Timestamp;

#[model]
pub struct EmailOtpCode {
    pub id: Uuid,
    pub email: String,
    pub user_id: Option<i64>,
    #[serde(skip)]
    pub code_hash: String,
    pub attempts: i32,
    pub max_attempts: i32,
    pub expires_at: Timestamp,
    pub consumed_at: Option<Timestamp>,
    pub created_at: Timestamp,
}
