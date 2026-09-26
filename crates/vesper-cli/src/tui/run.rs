//! Terminal setup/teardown and the event loop.

use std::io;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use crossterm::execute;
use crossterm::terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen};
use ratatui::backend::CrosstermBackend;
use ratatui::Terminal;
use tokio::sync::oneshot;

use crate::session_runtime::SessionHandle;
use crate::tui::app::{App, Screen};
use crate::tui::{input, ui};

/// Redraw at most this often; session telemetry arrives far faster.
const FRAME: Duration = Duration::from_millis(33);

pub async fn run(config_path: PathBuf) -> anyhow::Result<()> {
    let mut app = App::new(config_path)?;

    enable_raw_mode()?;
    execute!(io::stdout(), EnterAlternateScreen)?;
    // A panic anywhere must still hand the user their terminal back.
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        restore_terminal();
        default_hook(info);
    }));
    let mut terminal = Terminal::new(CrosstermBackend::new(io::stdout()))?;
    let mut keys = input::spawn_event_thread();
    let mut ticker = tokio::time::interval(FRAME);
    let mut last_draw = Instant::now() - FRAME;

    // Every wake-up (key, event, tick) may change the screen; the frame
    // budget alone throttles drawing.
    let result = loop {
        if last_draw.elapsed() >= FRAME {
            if let Err(e) = terminal.draw(|f| ui::draw(f, &mut app)) {
                break Err(e.into());
            }
            last_draw = Instant::now();
        }
        tokio::select! {
            biased;
            key = keys.recv() => match key {
                Some(ev) => {
                    app.on_event(ev);
                    last_draw -= FRAME; // input redraws immediately
                }
                None => break Ok(()),
            },
            Some(ev) = session_event(app.session_handle.as_mut()) => app.on_session_event(ev),
            result = loading(app.loading_rx.as_mut()) => app.on_load_done(result),
            _ = ticker.tick() => {
                if app.screen == Screen::Loading {
                    app.loading_tick = app.loading_tick.wrapping_add(1);
                }
                app.tick_meters();
            }
        }
        if app.should_quit {
            break Ok(());
        }
    };

    if let Some(h) = app.session_handle.take() {
        h.end().await;
    }
    restore_terminal();
    let _ = std::panic::take_hook(); // drop our hook along with the terminal
    app.save_config();
    result
}

fn restore_terminal() {
    let _ = disable_raw_mode();
    let _ = execute!(io::stdout(), LeaveAlternateScreen, crossterm::cursor::Show);
}

async fn session_event(handle: Option<&mut SessionHandle>) -> Option<vesper::SessionEvent> {
    match handle {
        Some(h) => h.events.recv().await,
        None => std::future::pending().await,
    }
}

async fn loading(rx: Option<&mut oneshot::Receiver<anyhow::Result<SessionHandle>>>) -> anyhow::Result<SessionHandle> {
    match rx {
        Some(rx) => rx.await.unwrap_or_else(|_| Err(anyhow::anyhow!("session build task died"))),
        None => std::future::pending().await,
    }
}
