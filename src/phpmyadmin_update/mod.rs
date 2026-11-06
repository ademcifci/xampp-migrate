//! Update phpMyAdmin independently of the rest of XAMPP.
//! Configuration checks, release metadata, verified pinning and extraction.
//! Preparation/config fixes, isolated authenticated validation, approved
//! missing-table creation, journaled switching/recovery/rollback/finalization.
pub mod artifact;
pub mod config;
pub mod inventory;
mod login;
pub mod prepare;
pub mod release;
pub mod schema;
pub mod storage;
pub mod storage_repair;
pub mod switch;
pub mod test_instance;
pub mod validate;
pub mod web_check;

#[cfg(test)]
mod qualification_tests;
