//! Update phpMyAdmin independently of the rest of XAMPP.
//! Configuration checks, release metadata, verified pinning and extraction.
//! File preparation and an isolated release-page check are available for
//! review; storage/login validation and live switching remain outstanding.
pub mod config;
pub mod inventory;
pub mod release;
pub mod artifact;
pub mod prepare;
pub mod web_check;
