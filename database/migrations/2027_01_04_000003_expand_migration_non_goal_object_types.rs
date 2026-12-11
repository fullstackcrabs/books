use laravel::db::{self, AnyTransaction};

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    db::query!(
        tx,
        "ALTER TABLE migration_object_identities
         DROP CONSTRAINT migration_object_identities_source_object_type_check"
    )
    .statement()
    .await?;
    db::query!(
        tx,
        "ALTER TABLE migration_object_identities
         ADD CONSTRAINT migration_object_identities_source_object_type_check
         CHECK (source_object_type IN (
             'account', 'tax_code', 'class', 'location', 'customer', 'vendor', 'employee',
             'journal_entry', 'bank_transaction', 'invoice', 'bill', 'payment', 'item',
             'attachment', 'currency', 'exchange_rate', 'opening_balance', 'payroll',
             'recurring_transaction', 'estimate', 'purchase_order', 'unsupported'
         ))"
    )
    .statement()
    .await?;
    db::query!(
        tx,
        "ALTER TABLE migration_objects
         DROP CONSTRAINT migration_objects_source_object_type_check"
    )
    .statement()
    .await?;
    db::query!(
        tx,
        "ALTER TABLE migration_objects
         ADD CONSTRAINT migration_objects_source_object_type_check
         CHECK (source_object_type IN (
             'account', 'tax_code', 'class', 'location', 'customer', 'vendor', 'employee',
             'journal_entry', 'bank_transaction', 'invoice', 'bill', 'payment', 'item',
             'attachment', 'currency', 'exchange_rate', 'opening_balance', 'payroll',
             'recurring_transaction', 'estimate', 'purchase_order', 'unsupported'
         ))"
    )
    .statement()
    .await?;
    Ok(())
}
