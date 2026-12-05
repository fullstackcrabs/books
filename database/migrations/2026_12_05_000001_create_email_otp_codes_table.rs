use laravel::db::{self, AnyTransaction};

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    db::query!(
        tx,
        "CREATE TABLE email_otp_codes (
            id UUID PRIMARY KEY,
            email TEXT NOT NULL,
            user_id BIGINT REFERENCES users(id) ON DELETE CASCADE,
            code_hash TEXT NOT NULL,
            attempts INT NOT NULL DEFAULT 0 CHECK (attempts >= 0),
            max_attempts INT NOT NULL DEFAULT 5 CHECK (max_attempts > 0),
            expires_at TIMESTAMPTZ NOT NULL,
            consumed_at TIMESTAMPTZ,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now()
        )"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE INDEX idx_email_otp_codes_email_created_at
         ON email_otp_codes (email, created_at DESC)"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE INDEX idx_email_otp_codes_active_email
         ON email_otp_codes (email)
         WHERE consumed_at IS NULL"
    )
    .statement()
    .await?;

    Ok(())
}
