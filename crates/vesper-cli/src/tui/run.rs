//! Terminal setup/teardown and the event loop.

use std::io;
use std::time::{Duration, Instant};

use crossterm::execute;
use crossterm::terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen};
use ratatui::backend::CrosstermBackend;
use ratatui::Terminal;

use crate::client;
use crate::tui::app::{App, Screen};
use crate::tui::{input, ui};

/// Redraw at most this often; session telemetry arrives far faster.
const FRAME: Duration = Duration::from_millis(33);

pub async fn run() -> anyhow::Result<()> {
    // Before the alternate screen, so "vesperd is not running" is readable.
    let (daemon, hello, mut from_daemon) = client::connect().await?;
    let mut app = App::new(daemon, hello)?;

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

    // Every wake-up (key, message, tick) may change the screen; the frame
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
            msg = from_daemon.recv() => match msg {
                Some(msg) => app.on_daemon(msg),
                None => break Err(anyhow::anyhow!("lost the connection to vesperd")),
            },
            _ = ticker.tick() => {
                if app.screen == Screen::Loading {
                    app.loading_tick = app.loading_tick.wrapping_add(1);
                }
            }
        }
        if app.should_quit {
            break Ok(());
        }
    };

    app.save_config();
    restore_terminal();
    let _ = std::panic::take_hook(); // drop our hook along with the terminal
    // Let the writer flush a last config save before the runtime stops.
    tokio::time::sleep(Duration::from_millis(50)).await;
    result
}

fn restore_terminal() {
    let _ = disable_raw_mode();
    let _ = execute!(io::stdout(), LeaveAlternateScreen, crossterm::cursor::Show);
}
