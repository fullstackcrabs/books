use laravel::db::{self, AnyTransaction};

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    db::query!(
        tx,
        "ALTER TABLE migration_verification_reports
         ADD COLUMN operation_id UUID"
    )
    .statement()
    .await?;
    db::query!(
        tx,
        "ALTER TABLE migration_verification_reports
         ADD CONSTRAINT migration_verification_reports_operation_fk
         FOREIGN KEY (workspace_id, batch_id, operation_id)
         REFERENCES migration_operations (workspace_id, batch_id, id) ON DELETE RESTRICT"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "ALTER TABLE migration_control_totals
         ADD COLUMN subject_type TEXT NOT NULL DEFAULT 'batch',
         ADD COLUMN subject_key TEXT NOT NULL DEFAULT 'batch',
         ADD COLUMN measure TEXT NOT NULL DEFAULT 'value'"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "ALTER TABLE migration_control_totals
         ADD CONSTRAINT migration_control_totals_subject_type_valid
         CHECK (subject_type IN (
             'batch', 'account', 'financial_account', 'tax_code', 'reconciliation', 'object_type', 'report_total', 'journal_group'
         ))",
    )
    .statement()
    .await?;
    db::query!(
        tx,
        "ALTER TABLE migration_control_totals
         ADD CONSTRAINT migration_control_totals_subject_key_bounded
         CHECK (octet_length(subject_key) BETWEEN 1 AND 512)",
    )
    .statement()
    .await?;
    db::query!(
        tx,
        "ALTER TABLE migration_control_totals
         ADD CONSTRAINT migration_control_totals_measure_valid
         CHECK (measure IN (
             'value', 'net_debit', 'debit_total', 'credit_total', 'count', 'inflow_total', 'outflow_total',
             'opening_balance', 'closing_balance', 'tax_amount', 'ending_balance', 'object_count', 'exchange_rate'
         ))",
    )
    .statement()
    .await?;
    db::query!(
        tx,
        "CREATE INDEX idx_migration_control_totals_report_subject
         ON migration_control_totals (workspace_id, batch_id, verification_report_id, report_kind, subject_type, subject_key, measure)"
    )
    .statement()
    .await?;
    Ok(())
}
