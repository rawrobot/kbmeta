//! `vocab-apply`: turn a reviewed tag-audit reply into vocabulary changes.
//!
//! The reviewing LLM only advises. This module makes applying its advice
//! deterministic and safe:
//!
//! * [`advice`]: read the reply line by line into typed [`advice::Advice`]
//!   commands, tolerating the shapes real replies come in (list dashes or
//!   none, code fences, blank lines);
//! * [`plan`]: check every command against the current vocabulary and the
//!   reply itself, and build an [`plan::ApplyPlan`] that is applied whole or
//!   not at all.

pub mod advice;
pub mod plan;
