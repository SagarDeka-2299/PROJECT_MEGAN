//! The web app, served by vesperd itself: `/` the app, `/classic` the
//! classic page (both embedded at build time by `vesper-web`). Opened from
//! here, the app dials the host it came from.

use std::sync::Arc;

pub fn serve(server: &vesper_observe::Server) {
    server.serve_page("/", Arc::from(vesper_web::APP));
    server.serve_page("/index.html", Arc::from(vesper_web::APP));
    server.serve_page("/classic", Arc::from(vesper_web::CLASSIC));
}
