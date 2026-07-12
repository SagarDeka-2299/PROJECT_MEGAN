//! Forwards crossterm events into a tokio channel so the main async loop
//! can `select!` them alongside other futures.

use crossterm::event::{self, Event};
use tokio::sync::mpsc;

pub fn spawn_event_thread() -> mpsc::UnboundedReceiver<Event> {
    let (tx, rx) = mpsc::unbounded_channel();
    std::thread::spawn(move || {
        loop {
            match event::poll(std::time::Duration::from_millis(100)) {
                Ok(true) => match event::read() {
                    Ok(ev) => {
                        if tx.send(ev).is_err() { return; }
                    }
                    Err(_) => return,
                },
                Ok(false) => continue,
                Err(_) => return,
            }
        }
    });
    rx
}
