//! Update phpMyAdmin independently of the rest of XAMPP.
//! Configuration checks, release metadata, verified pinning and extraction.
//! Preparation/config fixes, isolated authenticated validation, approved
//! missing-table creation, journaled switching/recovery/rollback/finalization.
pub mod config;
pub mod inventory;
pub mod release;
pub mod artifact;
pub mod prepare;
pub mod web_check;
pub mod storage;
pub mod storage_repair;
pub mod validate;
pub mod switch;
mod login;
pub mod test_instance;
pub mod schema;

#[cfg(test)]
mod qualification_tests;
