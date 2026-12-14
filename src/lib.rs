//! sieverk — SIE engine library.
//!
//! Parsers tolerate, the validator judges, and nothing in here touches a
//! database or the network. The binary in `main.rs` is only a thin CLI
//! over this crate.

use codepage_437::{FromCp437, CP437_CONTROL};

pub mod accounts;
pub mod chart;
pub mod completeness;
pub mod decision;
pub mod engine;
pub mod export_context;
pub mod ledger_export;
pub mod metadata;
pub mod money;
pub mod ruleset;
pub mod sie_writer;
pub mod snapshot;
pub mod sru;
pub mod tokenizer;
pub mod validator;
pub mod vouchers;
pub mod workspace;

/// SIE files declare `#FORMAT PC8`, which means IBM codepage 437 — a DOS-era
/// encoding. Reading them as UTF-8 turns å/ä/ö into mojibake, so decoding
/// is step zero, before any parsing.
///
/// (Real-world caveat: some exporters lie and emit ISO-8859-1 or UTF-8 anyway.
/// A robust reader eventually sniffs before assuming. Later problem.)
pub fn decode_sie_bytes(bytes: Vec<u8>) -> String {
    String::from_cp437(bytes, &CP437_CONTROL)
}
