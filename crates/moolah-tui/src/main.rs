//! `moolah` — terminal client. Holds no state of its own: every screen is a
//! query against the server, refreshed when the live event stream says so.

mod app;
mod ui;

use std::{sync::mpsc, time::Duration};

use clap::Parser;
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use moolah_client::MoolahClient;

use app::App;

#[derive(Parser)]
#[command(name = "moolah", version, about = "Moolah terminal client")]
struct Cli {
    /// Server URL.
    #[arg(long, env = "MOOLAH_URL", default_value = "http://127.0.0.1:7878")]
    url: String,
    /// API token from `moolah-server create-customer`.
    #[arg(long, env = "MOOLAH_TOKEN", hide_env_values = true)]
    token: String,
}

fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    let rt = tokio::runtime::Runtime::new()?;
    let client = MoolahClient::new(cli.url, cli.token).with_source("tui");

    rt.block_on(client.health())
        .map_err(|e| anyhow::anyhow!("cannot reach server: {e}"))?;

    // Live updates: a background task forwards stream messages to the UI loop
    // and reconnects with backoff if the connection drops.
    let (live_tx, live_rx) = mpsc::channel::<()>();
    rt.spawn({
        let client = client.clone();
        async move {
            let mut backoff = Duration::from_millis(500);
            loop {
                if let Ok(mut rx) = client.subscribe().await {
                    backoff = Duration::from_millis(500);
                    // Something may have changed while disconnected.
                    let _ = live_tx.send(());
                    while rx.recv().await.is_some() {
                        if live_tx.send(()).is_err() {
                            return;
                        }
                    }
                }
                tokio::time::sleep(backoff).await;
                backoff = (backoff * 2).min(Duration::from_secs(10));
            }
        }
    });

    let mut app = App::new(client, rt);
    app.refresh();

    let mut terminal = ratatui::init();
    let result = run(&mut terminal, &mut app, live_rx);
    ratatui::restore();
    result
}

fn run(
    terminal: &mut ratatui::DefaultTerminal,
    app: &mut App,
    live_rx: mpsc::Receiver<()>,
) -> anyhow::Result<()> {
    loop {
        terminal.draw(|f| ui::draw(f, app))?;

        if event::poll(Duration::from_millis(200))?
            && let Event::Key(key) = event::read()?
            && key.kind == KeyEventKind::Press
        {
            {
                match key.code {
                    KeyCode::Char('q') | KeyCode::Esc => return Ok(()),
                    KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                        return Ok(());
                    }
                    KeyCode::Tab => app.toggle_tab(),
                    KeyCode::Char('j') | KeyCode::Down => app.move_selection(1),
                    KeyCode::Char('k') | KeyCode::Up => app.move_selection(-1),
                    KeyCode::Char('h') | KeyCode::Left => app.shift_month(-1),
                    KeyCode::Char('l') | KeyCode::Right => app.shift_month(1),
                    KeyCode::Char('r') => app.refresh(),
                    _ => {}
                }
            }
        }

        // Coalesce bursts of invalidations into one refresh.
        if live_rx.try_iter().count() > 0 {
            app.refresh();
        }
    }
}
