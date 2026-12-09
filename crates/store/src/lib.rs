//! On-disk storage for connection profiles, settings, the app's state and query history, and the
//! SQL script files the editor opens and saves.
//!
//! Secrets never go through this crate's files: they are kept in the OS keychain
//! ([`keychain`]), or in memory when there is none.

pub mod fs;
pub mod import;
pub mod keychain;
pub mod keymap;
pub mod profiles;
pub mod queries;
pub mod script;
pub mod settings;
pub mod state;
