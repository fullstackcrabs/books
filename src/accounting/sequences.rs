use laravel::db;
use laravel::str::{self, Uuid};

pub struct NumberSequenceService;

impl NumberSequenceService {
    /// Atomically allocates the next formatted entry number for `(workspace_id, sequence_key)`.
    pub async fn next_number(workspace_id: Uuid, sequence_key: &str, default_prefix: &str) -> laravel::Result<String> {
        #[derive(laravel::db::FromRow)]
        struct SeqRow {
            prefix: String,
            allocated: i64,
            padding: i16,
        }

        let id = str::uuid();
        let row: SeqRow = db::query!(
            "INSERT INTO number_sequences (id, workspace_id, sequence_key, prefix, next_number, padding)
             VALUES ({id}, {workspace_id}, {sequence_key}, {default_prefix}, 2, 6)
             ON CONFLICT (workspace_id, sequence_key)
             DO UPDATE SET next_number = number_sequences.next_number + 1, updated_at = now()
             RETURNING prefix, (next_number - 1) AS allocated, padding"
        )
        .insert_returning_as()
        .await?
        .ok_or_else(|| laravel::Error::msg("Failed to allocate sequence number"))?;

        let width = usize::try_from(row.padding.max(1)).unwrap_or(6);
        Ok(format!("{}{:0width$}", row.prefix, row.allocated))
    }
}
