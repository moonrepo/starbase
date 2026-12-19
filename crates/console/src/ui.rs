use crate::console::Console;
use crate::console_error::ConsoleError;
use crate::reporter::Reporter;
use crate::stream::{ConsoleStream, ConsoleStreamType};
use futures_util::stream::{self, BoxStream, StreamExt};
use iocraft::prelude::*;
use std::{env, io};

pub use crate::components::*;
pub use crate::theme::*;

fn is_forced_tty() -> bool {
    env::var("STARBASE_FORCE_TTY").is_ok_and(|value| !value.is_empty())
}

fn is_ignoring_ctrl_c() -> bool {
    env::var("STARBASE_IGNORE_CTRL_C").is_ok_and(|value| !value.is_empty())
}

fn is_dumb_terminal() -> bool {
    env::var("TERM").is_ok_and(|value| value == "dumb")
}

/// `size()` runs `tput` twice when there's no terminal, so use the width
/// that it would report instead.
#[cfg(unix)]
fn get_terminal_width() -> Option<u16> {
    if let Ok(size) = crossterm::terminal::window_size() {
        return Some(size.columns);
    }

    // Unknown without a `TERM`, like in CI environments
    env::var_os("TERM")?;

    Some(
        env::var("COLUMNS")
            .ok()
            .and_then(|value| value.parse().ok())
            .unwrap_or(80),
    )
}

#[cfg(not(unix))]
fn get_terminal_width() -> Option<u16> {
    crossterm::terminal::size().ok().map(|size| size.0)
}

/// Runs a render loop without touching the terminal, so that components
/// still run to completion on streams that can't display them.
struct HeadlessBackend;

impl TerminalBackend for HeadlessBackend {
    fn clear_canvas(&mut self) -> io::Result<()> {
        Ok(())
    }

    fn write_canvas(&mut self, _prev: Option<&Canvas>, _canvas: &Canvas) -> io::Result<()> {
        Ok(())
    }

    fn print_above(&mut self, _messages: &[Passthrough<'_>]) -> io::Result<()> {
        Ok(())
    }

    fn event_stream(&mut self) -> io::Result<BoxStream<'static, io::Result<TerminalEvent>>> {
        Ok(stream::pending().boxed())
    }
}

pub struct RenderOptions {
    pub handle_interrupt: bool,
    pub fullscreen: bool,
    pub ignore_ctrl_c: bool,
    pub stream: ConsoleStreamType,
}

impl Default for RenderOptions {
    fn default() -> Self {
        Self {
            handle_interrupt: false,
            fullscreen: false,
            ignore_ctrl_c: is_ignoring_ctrl_c(),
            stream: ConsoleStreamType::Stdout,
        }
    }
}

impl RenderOptions {
    pub fn stderr() -> Self {
        Self {
            stream: ConsoleStreamType::Stderr,
            ..Default::default()
        }
    }

    pub fn stdout() -> Self {
        Self::default()
    }
}

impl ConsoleStream {
    fn is_ansi_terminal(&self) -> bool {
        is_forced_tty() || (self.is_terminal() && !is_dumb_terminal())
    }

    pub fn render<T: Component>(
        &self,
        element: Element<'_, T>,
        mut theme: ConsoleTheme,
    ) -> Result<(), ConsoleError> {
        let is_tty = self.is_ansi_terminal();

        theme.supports_color = env::var("NO_COLOR").is_err() && is_tty;

        let width = if is_tty { get_terminal_width() } else { None };

        let canvas = element! {
            ContextProvider(value: Context::owned(RenderWidth(width.unwrap_or(0)))) {
                ContextProvider(value: Context::owned(theme)) {
                    #(element)
                }
            }
        }
        .render(width.map(usize::from));

        let buffer = self.buffer();

        if is_tty {
            canvas
                .write_ansi(buffer)
                .map_err(|error| ConsoleError::RenderFailed {
                    error: Box::new(error),
                })?;
        } else {
            canvas
                .write(buffer)
                .map_err(|error| ConsoleError::RenderFailed {
                    error: Box::new(error),
                })?;
        }

        self.flush()?;

        Ok(())
    }

    pub async fn render_interactive<T: Component>(
        &self,
        element: Element<'_, T>,
        theme: ConsoleTheme,
        options: RenderOptions,
    ) -> Result<(), ConsoleError> {
        let is_tty = self.is_ansi_terminal();

        // If not a TTY, exit immediately
        if !is_tty {
            return Ok(());
        }

        self.render_loop(element, theme, options).await
    }

    pub async fn render_loop<T: Component>(
        &self,
        element: Element<'_, T>,
        mut theme: ConsoleTheme,
        options: RenderOptions,
    ) -> Result<(), ConsoleError> {
        let is_tty = self.is_ansi_terminal();

        theme.supports_color = env::var("NO_COLOR").is_err() && is_tty;

        self.flush()?;

        let mut element = element! {
            ContextProvider(value: Context::owned(theme)) {
                #(element)
            }
        }
        .into_any();

        if options.handle_interrupt {
            element = element! {
                SignalContainer {
                    #(element)
                }
            }
            .into_any();
        }

        let mut renderer = element.render_loop().output(match self.stream {
            ConsoleStreamType::Stderr => Output::Stderr,
            ConsoleStreamType::Stdout => Output::Stdout,
        });

        if !is_tty {
            renderer = renderer.backend(HeadlessBackend);
        }

        if options.fullscreen {
            renderer = renderer.fullscreen();
        }

        if options.handle_interrupt || options.ignore_ctrl_c {
            renderer = renderer.ignore_ctrl_c();
        }

        renderer.await.map_err(|error| ConsoleError::RenderFailed {
            error: Box::new(error),
        })?;

        self.flush()?;

        if options.handle_interrupt && received_interrupt_signal() {
            std::process::exit(130);
        }

        Ok(())
    }
}

impl<R: Reporter> Console<R> {
    pub fn render<T: Component>(&self, element: Element<'_, T>) -> Result<(), ConsoleError> {
        self.render_with_options(element, RenderOptions::stdout())
    }

    pub fn render_err<T: Component>(&self, element: Element<'_, T>) -> Result<(), ConsoleError> {
        self.render_with_options(element, RenderOptions::stderr())
    }

    pub fn render_with_options<T: Component>(
        &self,
        element: Element<'_, T>,
        options: RenderOptions,
    ) -> Result<(), ConsoleError> {
        match options.stream {
            ConsoleStreamType::Stderr => self.err.render(element, self.theme()),
            ConsoleStreamType::Stdout => self.out.render(element, self.theme()),
        }
    }

    pub async fn render_interactive<T: Component>(
        &self,
        element: Element<'_, T>,
    ) -> Result<(), ConsoleError> {
        self.render_interactive_with_options(element, RenderOptions::stdout())
            .await
    }

    pub async fn render_interactive_err<T: Component>(
        &self,
        element: Element<'_, T>,
    ) -> Result<(), ConsoleError> {
        self.render_interactive_with_options(element, RenderOptions::stderr())
            .await
    }

    pub async fn render_interactive_with_options<T: Component>(
        &self,
        element: Element<'_, T>,
        options: RenderOptions,
    ) -> Result<(), ConsoleError> {
        match options.stream {
            ConsoleStreamType::Stderr => {
                self.err
                    .render_interactive(element, self.theme(), options)
                    .await
            }
            ConsoleStreamType::Stdout => {
                self.out
                    .render_interactive(element, self.theme(), options)
                    .await
            }
        }
    }

    pub async fn render_loop<T: Component>(
        &self,
        element: Element<'_, T>,
    ) -> Result<(), ConsoleError> {
        self.render_loop_with_options(element, RenderOptions::stdout())
            .await
    }

    pub async fn render_loop_err<T: Component>(
        &self,
        element: Element<'_, T>,
    ) -> Result<(), ConsoleError> {
        self.render_loop_with_options(element, RenderOptions::stderr())
            .await
    }

    pub async fn render_loop_with_options<T: Component>(
        &self,
        element: Element<'_, T>,
        options: RenderOptions,
    ) -> Result<(), ConsoleError> {
        match options.stream {
            ConsoleStreamType::Stderr => self.err.render_loop(element, self.theme(), options).await,
            ConsoleStreamType::Stdout => self.out.render_loop(element, self.theme(), options).await,
        }
    }
}
