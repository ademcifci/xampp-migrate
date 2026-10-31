//! Update phpMyAdmin independently of the rest of XAMPP.
//! Configuration checks, release metadata, verified pinning and extraction.
//! Preparation and switching the live folder are not yet exposed.
pub mod config;
pub mod inventory;
pub mod release;
pub mod artifact;
