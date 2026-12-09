mod benchmark;
mod inspire;

use laravel::schedule::{self, Schedule};

#[schedule::tasks]
fn schedule(schedule: &mut Schedule) {
    schedule.command("inspire").hourly();
    schedule
        .call(crate::statement_reading::StatementReading::purge_expired)
        .hourly();
}
