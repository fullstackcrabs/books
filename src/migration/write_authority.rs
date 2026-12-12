/// Capability token for migration-owned journal writes. The type is visible so the accounting
/// service can require it, but its constructor is scoped to the migration module tree; HTTP
/// handlers and ordinary ingestion writers cannot issue one.
#[derive(Debug, Clone, Copy)]
pub(crate) struct MigrationJournalWriteAuthority(());

impl MigrationJournalWriteAuthority {
    pub(super) fn issue() -> Self {
        Self(())
    }
}
