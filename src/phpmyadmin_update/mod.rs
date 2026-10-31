//! Update phpMyAdmin independently of the rest of XAMPP.
//! Configuration checks, release metadata, verified pinning and extraction.
//! File preparation and an isolated release-page check are available for
//! review, alongside read-only storage checks. Authenticated login validation
//! and live switching remain outstanding.
pub mod config;
pub mod inventory;
pub mod release;
pub mod artifact;
pub mod prepare;
pub mod web_check;
pub mod storage;
