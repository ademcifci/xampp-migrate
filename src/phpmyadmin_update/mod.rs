//! Update phpMyAdmin independently of the rest of XAMPP.
//! Configuration checks, release metadata, verified pinning and extraction.
//! File preparation is available for review; runtime validation and live
//! switching are not yet exposed.
pub mod config;
pub mod inventory;
pub mod release;
pub mod artifact;
pub mod prepare;
