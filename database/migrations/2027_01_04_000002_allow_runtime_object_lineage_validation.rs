use laravel::db::{self, AnyTransaction};

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    db::query!(
        tx,
        "CREATE OR REPLACE FUNCTION enforce_migration_object_lineage()
         RETURNS trigger AS $$
         DECLARE
             identity_root UUID;
             identity_type TEXT;
             batch_root UUID;
             max_version INTEGER;
             head_id UUID;
             identity_lock_key TEXT;
         BEGIN
             SELECT root_batch_id, source_object_type
               INTO identity_root, identity_type
             FROM migration_object_identities
             WHERE workspace_id = NEW.workspace_id AND id = NEW.object_identity_id;
             IF NOT FOUND THEN
                 RAISE EXCEPTION 'migration object identity missing';
             END IF;
             IF identity_type <> NEW.source_object_type THEN
                 RAISE EXCEPTION 'migration object type does not match its identity';
             END IF;

             SELECT root_batch_id INTO batch_root
             FROM migration_batches
             WHERE workspace_id = NEW.workspace_id AND id = NEW.batch_id;
             IF NOT FOUND OR batch_root <> identity_root THEN
                 RAISE EXCEPTION 'migration object batch does not belong to the identity root chain';
             END IF;

             PERFORM id
             FROM migration_batches
             WHERE workspace_id = NEW.workspace_id AND id = identity_root
             FOR NO KEY UPDATE;

             identity_lock_key := NEW.workspace_id::text || ':' || NEW.object_identity_id::text;
             PERFORM pg_advisory_xact_lock(hashtextextended(identity_lock_key, 0));

             SELECT max(object_version_number) INTO max_version
             FROM migration_objects
             WHERE workspace_id = NEW.workspace_id AND object_identity_id = NEW.object_identity_id;

             IF NEW.object_version_number = 1 THEN
                 IF max_version IS NOT NULL THEN
                     RAISE EXCEPTION 'migration object first version must be unique';
                 END IF;
                 RETURN NEW;
             END IF;

             IF max_version IS DISTINCT FROM NEW.object_version_number - 1 THEN
                 RAISE EXCEPTION 'migration object versions must extend the immediate chain head';
             END IF;

             SELECT id INTO head_id
             FROM migration_objects
             WHERE workspace_id = NEW.workspace_id
               AND object_identity_id = NEW.object_identity_id
               AND object_version_number = max_version;
             IF head_id IS DISTINCT FROM NEW.supersedes_migration_object_id THEN
                 RAISE EXCEPTION 'migration object successor must supersede the current chain head';
             END IF;
             RETURN NEW;
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;

    Ok(())
}
