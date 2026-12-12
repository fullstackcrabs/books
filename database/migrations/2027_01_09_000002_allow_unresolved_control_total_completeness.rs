use laravel::db::{self, AnyTransaction};

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    db::query!(
        tx,
        "DO $$
         DECLARE
             constraint_name text;
         BEGIN
             SELECT conname INTO constraint_name
             FROM pg_constraint
             WHERE conrelid = 'migration_control_totals'::regclass
               AND contype = 'c'
               AND pg_get_constraintdef(oid) = 'CHECK (((expected_value IS NULL) = (actual_value IS NULL)))'
             LIMIT 1;
             IF constraint_name IS NOT NULL THEN
                 EXECUTE format('ALTER TABLE migration_control_totals DROP CONSTRAINT %I', constraint_name);
             END IF;
         END $$"
    )
    .statement()
    .await?;
    db::query!(
        tx,
        "DO $$
         DECLARE
             constraint_name text;
         BEGIN
             SELECT conname INTO constraint_name
             FROM pg_constraint
             WHERE conrelid = 'migration_control_totals'::regclass
               AND contype = 'c'
               AND pg_get_constraintdef(oid) = 'CHECK (((expected_count IS NULL) = (actual_count IS NULL)))'
             LIMIT 1;
             IF constraint_name IS NOT NULL THEN
                 EXECUTE format('ALTER TABLE migration_control_totals DROP CONSTRAINT %I', constraint_name);
             END IF;
         END $$"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "ALTER TABLE migration_control_totals
         DROP CONSTRAINT migration_control_totals_report_kind_check"
    )
    .statement()
    .await?;
    db::query!(
        tx,
        "ALTER TABLE migration_control_totals
         ADD CONSTRAINT migration_control_totals_report_kind_valid
         CHECK (report_kind IN (
             'trial_balance', 'balance_sheet', 'profit_and_loss', 'journal_count',
             'bank_transaction_count', 'cash_bank_balance', 'tax_summary', 'reconciliation_summary', 'custom_control'
         ))"
    )
    .statement()
    .await?;
    db::query!(
        tx,
        "ALTER TABLE migration_control_totals
         ADD CONSTRAINT migration_control_totals_value_completeness_truthful
         CHECK (
             (expected_value IS NULL) = (actual_value IS NULL)
             OR result = 'unresolved'
         )"
    )
    .statement()
    .await?;
    db::query!(
        tx,
        "ALTER TABLE migration_control_totals
         ADD CONSTRAINT migration_control_totals_count_completeness_truthful
         CHECK (
             (expected_count IS NULL) = (actual_count IS NULL)
             OR result = 'unresolved'
         )"
    )
    .statement()
    .await?;
    Ok(())
}
