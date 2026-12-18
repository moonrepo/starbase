use starbase_styles::theme::create_graphical_theme;
use std::fmt;
use std::sync::LazyLock;

pub use miette::*;

// Building the handler inspects the environment and terminal, so only do it once
static HANDLER: LazyLock<MietteHandler> = LazyLock::new(|| {
    MietteHandlerOpts::new()
        .with_cause_chain()
        .graphical_theme(create_graphical_theme())
        .build()
});

// Every report must own its handler, so this forwards to the shared one
struct SharedHandler;

impl ReportHandler for SharedHandler {
    fn debug(&self, error: &dyn Diagnostic, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        HANDLER.debug(error, f)
    }
}

/// Setup miette for enhanced error reporting.
pub fn setup_miette() {
    miette::set_panic_hook();

    miette::set_hook(Box::new(|_| Box::new(SharedHandler))).unwrap();
}
