use laravel::db::{self, AnyTransaction};

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    db::query!(
        tx,
        "CREATE TABLE workspaces (
            id UUID PRIMARY KEY,
            name TEXT NOT NULL,
            slug TEXT NOT NULL UNIQUE,
            functional_currency VARCHAR(3) NOT NULL DEFAULT 'PHP',
            timezone TEXT NOT NULL DEFAULT 'Asia/Manila',
            fiscal_year_start_month SMALLINT NOT NULL DEFAULT 1
                CHECK (fiscal_year_start_month BETWEEN 1 AND 12),
            coa_preset TEXT,
            tax_id TEXT,
            books_closed_through DATE,
            created_by BIGINT REFERENCES users(id) ON DELETE SET NULL,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
        )"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TABLE workspace_members (
            id UUID PRIMARY KEY,
            workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
            user_id BIGINT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
            role TEXT NOT NULL CHECK (role IN ('owner', 'admin', 'accountant', 'bookkeeper', 'viewer')),
            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            UNIQUE (workspace_id, user_id)
        )"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE INDEX idx_workspace_members_user_id ON workspace_members (user_id)"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE OR REPLACE FUNCTION prevent_last_workspace_owner_loss()
         RETURNS TRIGGER AS $$
         DECLARE
             remaining_owners INT;
             workspace_exists BOOLEAN;
         BEGIN
             IF OLD.role <> 'owner' THEN
                 RETURN COALESCE(NEW, OLD);
             END IF;

             IF TG_OP = 'UPDATE' AND NEW.role = 'owner' AND NEW.workspace_id = OLD.workspace_id THEN
                 RETURN NEW;
             END IF;

             SELECT EXISTS(SELECT 1 FROM workspaces WHERE id = OLD.workspace_id)
             INTO workspace_exists;

             IF NOT workspace_exists THEN
                 RETURN COALESCE(NEW, OLD);
             END IF;

             SELECT COUNT(*) INTO remaining_owners
             FROM workspace_members
             WHERE workspace_id = OLD.workspace_id
               AND role = 'owner'
               AND id <> OLD.id;

             IF remaining_owners = 0 THEN
                 RAISE EXCEPTION 'Workspace must retain at least one owner'
                     USING ERRCODE = 'check_violation';
             END IF;

             RETURN COALESCE(NEW, OLD);
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TRIGGER trg_prevent_last_workspace_owner_loss
         BEFORE UPDATE OR DELETE ON workspace_members
         FOR EACH ROW
         EXECUTE FUNCTION prevent_last_workspace_owner_loss()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TABLE workspace_invitations (
            id UUID PRIMARY KEY,
            workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
            email TEXT NOT NULL,
            role TEXT NOT NULL CHECK (role IN ('owner', 'admin', 'accountant', 'bookkeeper', 'viewer')),
            token_hash TEXT NOT NULL UNIQUE,
            invited_by BIGINT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
            expires_at TIMESTAMPTZ NOT NULL,
            accepted_at TIMESTAMPTZ,
            revoked_at TIMESTAMPTZ,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
        )"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE INDEX idx_workspace_invitations_workspace_email
         ON workspace_invitations (workspace_id, lower(email))"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TABLE workspace_secrets (
            id UUID PRIMARY KEY,
            workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
            name TEXT NOT NULL,
            secret_type TEXT NOT NULL,
            encrypted_value TEXT NOT NULL,
            last_used_at TIMESTAMPTZ,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            UNIQUE (workspace_id, name)
        )"
    )
    .statement()
    .await?;

    Ok(())
}
