//! `phototool`: a native eframe/egui launcher for the seven workspace CLIs and
//! the three-stage pick/flow/review workflow.
//!
//! The GUI only builds argument vectors and starts worker subprocesses. A
//! worker is this same executable with `PHOTOTOOL_WORKER=<crate>`; it calls the
//! selected crate's public `Args`/`run`, so the UI process never initializes
//! ORT or a tool's state. The three workflow stages run the shipped shell
//! scripts in a subprocess instead.

pub mod form;
pub mod gui;
pub mod i18n;
pub mod pipeline;
pub mod worker;

pub use form::{Forms, Tool};
pub use pipeline::{PipelineForm, PipelineStage};
pub use worker::{WORKER_ENV, run_from_env};
