//! Hardware cursor ordering around terminal paints during a model turn.

use ratatui::{Frame, Terminal, backend::Backend};

use super::Anchored;

/// Hide only before a non-empty paint. Defer ratatui's show request until its final cursor
/// positioning and flush have completed, so the caret never appears at an intermediate cell.
pub(super) fn draw_frame<B: Backend>(
    terminal: &mut Terminal<Anchored<B>>,
    guard: bool,
    render: impl FnOnce(&mut Frame<'_>),
) -> Result<(), B::Error> {
    if !guard {
        terminal.draw(render)?;
        return Ok(());
    }
    terminal.backend_mut().frame_show = Some(false);
    let result = terminal.draw(render).map(|_| ());
    let backend = terminal.backend_mut();
    let show = backend.frame_show.take() == Some(true);
    result?;
    if show {
        backend.show_cursor()?;
        backend.flush()?;
    }
    Ok(())
}
