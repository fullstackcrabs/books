pub mod accounting;
pub mod ai;
mod app;
pub mod business_rules;
pub mod config;
mod console;
pub mod events;
pub mod http;
pub mod ingestion;
pub mod jobs;
pub mod listeners;
mod lock_order;
pub mod mail;
pub mod migration;
pub mod models;
pub mod proposals;
pub mod routes;
pub mod rule_feedback;
pub mod rule_proposals;
pub mod rules;
#[path = "../database/seeders/mod.rs"]
pub mod seeders;
pub mod statement_reading;
pub mod tenancy;
pub mod testing;
pub mod webhooks;

pub use app::{configure, create};
