mod app;
mod cli;
mod core;
mod downloader;
mod network;
mod registry;
mod service;
mod web;

use clap::Parser;
use cli::{handle_command, Cli};
use std::env;
use std::path::PathBuf;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();

    // Determine target server directory (either --dir flag or current working directory)
    let server_dir = cli
        .dir
        .unwrap_or_else(|| env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));

    // Crea la directory SOLO per i comandi che la popolano davvero (wizard/init):
    // `gsmm status -d /percorso/con/typo` non deve creare cartelle spurie.
    let creates_server = matches!(cli.command, Some(cli::Commands::Init { .. }));
    if creates_server && !server_dir.exists() {
        tokio::fs::create_dir_all(&server_dir).await?;
    }

    // Aperto dall'icona (menu/desktop): se qualcosa va storto la finestra del
    // terminale si chiuderebbe subito senza lasciar leggere l'errore.
    let is_app = matches!(cli.command, None | Some(cli::Commands::App { .. }));

    if let Err(e) = handle_command(cli.command, &server_dir).await {
        eprintln!("\n❌ Errore: {}", e);
        if is_app && std::io::IsTerminal::is_terminal(&std::io::stdin()) {
            eprintln!("\nPremi Invio per chiudere…");
            let mut s = String::new();
            let _ = std::io::stdin().read_line(&mut s);
        }
        std::process::exit(1);
    }

    Ok(())
}
