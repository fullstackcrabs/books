mod benchmark;
mod inspire;

use laravel::schedule::{self, Schedule};

#[schedule::tasks]
fn schedule(schedule: &mut Schedule) {
    schedule.command("inspire").hourly();
    schedule
        .call(crate::statement_reading::StatementReading::purge_expired)
        .hourly();
    schedule
        .call(crate::jobs::sweep_stale_apply_proposals_task)
        .every_minute();
    schedule
        .call(crate::jobs::recover_completed_extraction_bridges_task)
        .every_minute();
}
