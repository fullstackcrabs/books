use laravel::db::{self, AnyTransaction};

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    db::query!(
        tx,
        r"CREATE OR REPLACE FUNCTION validate_migration_verification_remediation_provenance()
         RETURNS trigger AS $$
         DECLARE
             corrective_kind TEXT;
             corrective_parent UUID;
             corrective_status TEXT;
             remediated_batch UUID;
             remediated_type TEXT;
             remediated_result TEXT;
         BEGIN
             IF NEW.overall_result = 'passed'
                AND NEW.verification_type = 'post_commit_verification'
                AND EXISTS (
                    SELECT 1
                    FROM migration_batches corrective
                    WHERE corrective.workspace_id = NEW.workspace_id
                      AND corrective.parent_batch_id = NEW.batch_id
                      AND corrective.batch_kind = 'corrective_remediation'
                ) THEN
                 RAISE EXCEPTION 'plain passed post-commit verification is unavailable once corrective remediation lineage exists';
             END IF;

             IF NEW.overall_result <> 'passed_with_remediation' THEN
                 RETURN NEW;
             END IF;
             IF NEW.verification_type <> 'post_commit_verification' THEN
                 RAISE EXCEPTION 'passed-with-remediation verification must be post-commit verification';
             END IF;
             SELECT batch_kind, parent_batch_id, status
               INTO corrective_kind, corrective_parent, corrective_status
             FROM migration_batches
             WHERE workspace_id = NEW.workspace_id AND id = NEW.corrective_remediation_batch_id;
             IF NOT FOUND
                OR corrective_kind <> 'corrective_remediation'
                OR corrective_parent <> NEW.batch_id
                OR corrective_status <> 'verified' THEN
                 RAISE EXCEPTION 'passed-with-remediation verification requires a verified corrective child batch';
             END IF;
             SELECT batch_id, verification_type, overall_result
               INTO remediated_batch, remediated_type, remediated_result
             FROM migration_verification_reports
             WHERE workspace_id = NEW.workspace_id AND id = NEW.remediates_verification_report_id;
             IF NOT FOUND
                OR remediated_batch <> NEW.batch_id
                OR remediated_type <> 'post_commit_verification'
                OR remediated_result NOT IN ('failed', 'unresolved') THEN
                 RAISE EXCEPTION 'passed-with-remediation verification must reference the failed post-commit report it remediates';
             END IF;
             RETURN NEW;
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;

    Ok(())
}
