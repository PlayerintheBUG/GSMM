pub mod commands;
pub mod interactive;

pub use commands::{handle_command, handle_console_input};

use clap::{Parser, Subcommand};
use std::path::PathBuf;

#[derive(Parser, Debug)]
#[command(name = "gsmm")]
#[command(author = "PlayerintheBUG")]
#[command(version)]
#[command(about = "Lightweight Minecraft Server Manager (CLI & Web UI)", long_about = None)]
pub struct Cli {
    /// Directory del server (default: directory corrente)
    #[arg(short, long, global = true)]
    pub dir: Option<PathBuf>,

    #[command(subcommand)]
    pub command: Option<Commands>,
}

#[derive(Subcommand, Debug)]
pub enum Commands {
    /// Inizializza e configura un nuovo server Minecraft
    Init {
        /// Versione di Minecraft (es. 1.21.1)
        #[arg(short = 'v', long)]
        version: Option<String>,

        /// Loader (vanilla, paper, purpur, fabric, neoforge)
        #[arg(short = 'l', long)]
        loader: Option<String>,

        /// RAM massima in MB (es. 4096)
        #[arg(short = 'r', long)]
        ram: Option<u32>,

        /// Lista di mod da installare (separate da virgola)
        #[arg(short = 'm', long)]
        mods: Option<String>,

        /// Nome identificativo per questo server (usato nel registro globale)
        #[arg(short = 'n', long)]
        name: Option<String>,
    },

    /// Avvia il server Minecraft in console interattiva
    Start {
        /// RAM massima in MB per questo avvio (opzionale)
        #[arg(short = 'r', long)]
        ram: Option<u32>,

        /// Modalità supervisore senza console (per systemd/Task Scheduler):
        /// log su stdout, SIGTERM/SIGINT = arresto graceful
        #[arg(short = 'D', long)]
        daemon: bool,
    },

    /// Arresta il server (se gestito da GSMM in questa directory, via lock file)
    Stop,

    /// Mostra lo stato del server e la configurazione
    Status,

    /// Aggiorna la versione o il modloader mantenendo intatto il mondo
    Upgrade {
        /// Nuova versione di Minecraft (es. 1.21.4)
        #[arg(short = 'v', long)]
        version: Option<String>,

        /// Nuovo loader (vanilla, paper, fabric, neoforge, purpur)
        #[arg(short = 'l', long)]
        loader: Option<String>,

        /// Crea un backup del mondo prima di procedere
        #[arg(short = 'b', long)]
        backup: Option<bool>,
    },

    /// Backup del mondo e delle configurazioni (crea / elenca / ripristina)
    #[command(subcommand)]
    Backup(BackupCommands),

    /// Gestione delle mod da Modrinth
    #[command(subcommand)]
    Mod(ModCommands),

    /// Diagnostica di rete: IP pubblico, LAN e stato porta
    Check {
        /// Porta da verificare (default: dalla config o 25565)
        #[arg(short, long)]
        port: Option<u16>,
    },

    /// Avvia l'interfaccia grafica Web
    Web {
        /// Porta su cui avviare il server web (default: 8080)
        #[arg(short, long, default_value = "8080")]
        port: u16,

        /// Indirizzo di ascolto (default: 0.0.0.0; usa 127.0.0.1 per solo locale)
        #[arg(short = 'H', long, default_value = "0.0.0.0")]
        host: String,

        /// Non aprire automaticamente il browser
        #[arg(long)]
        no_open: bool,
    },

    /// Gestione del registro globale dei server GSMM
    #[command(subcommand)]
    Server(ServerCommands),

    /// Installa/rimuovi GSMM come servizio di sistema (systemd/launchd/Windows)
    #[command(subcommand)]
    Service(ServiceCommands),
}

#[derive(Subcommand, Debug)]
pub enum ServerCommands {
    /// Elenca tutti i server registrati nel registro globale
    List,

    /// Aggiunge un server esistente al registro globale
    Add {
        /// Nome identificativo del server (es. survival, creative)
        name: String,
        /// Percorso alla cartella del server (default: directory corrente)
        #[arg(short, long)]
        path: Option<PathBuf>,
    },

    /// Rimuove un server dal registro globale (non cancella i file)
    Remove {
        /// Nome del server da rimuovere
        name: String,
    },
}

#[derive(Subcommand, Debug)]
pub enum ServiceCommands {
    /// Installa GSMM come servizio di avvio automatico del sistema
    Install {
        /// Nome del servizio (es. survival). Default: nome nella config del server corrente
        #[arg(short, long)]
        name: Option<String>,
        /// Percorso al binario gsmm (default: binario corrente)
        #[arg(short, long)]
        bin: Option<String>,
    },

    /// Rimuove il servizio di sistema installato
    Uninstall {
        /// Nome del servizio da rimuovere
        name: String,
    },

    /// Mostra lo stato del servizio di sistema
    Status {
        /// Nome del servizio
        name: String,
    },
}

#[derive(Subcommand, Debug)]
pub enum BackupCommands {
    /// Crea un nuovo backup del mondo e delle configurazioni
    Create {
        /// Quanti backup mantenere (i più vecchi vengono eliminati, default 10)
        #[arg(short, long, default_value = "10")]
        keep: usize,
    },

    /// Elenca i backup disponibili
    List,

    /// Ripristina un backup (sovrascrive mondo e configurazioni)
    Restore {
        /// Nome o percorso del file .tar.gz (default: cerca in backups/)
        file: String,

        /// Non chiedere conferma
        #[arg(short = 'y', long)]
        yes: bool,
    },
}

#[derive(Subcommand, Debug)]
pub enum ModCommands {
    /// Cerca mod su Modrinth
    Search {
        /// Termine di ricerca
        query: String,
        /// Limite risultati (default 5)
        #[arg(short, long, default_value = "5")]
        limit: u32,
    },

    /// Installa una o più mod da Modrinth
    Add {
        /// Nome o slug della mod (es. 'lithium', 'sodium')
        slugs: Vec<String>,
    },

    /// Elenca le mod attualmente installate
    List,

    /// Rimuove una mod installata
    Remove {
        /// Nome del file .jar o slug della mod
        filename: String,
    },
}
