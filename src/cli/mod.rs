pub mod commands;
pub mod interactive;

pub use commands::{handle_command, handle_console_input};

use clap::{Parser, Subcommand};
use std::path::PathBuf;

#[derive(Parser, Debug)]
#[command(name = "gsmm")]
#[command(author = "PlayerintheBUG")]
#[command(version)]
#[command(about = "Lightweight Minecraft Server Manager (TUI, CLI & Web UI)", long_about = None)]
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
        /// Versione di Minecraft (es. 26.4 o 1.21.11; default: ultima release)
        #[arg(short = 'v', long)]
        version: Option<String>,

        /// Loader (vanilla, paper, purpur, fabric, forge, neoforge)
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

    /// Arresta il server avviato da un altro processo GSMM (via RCON o SIGTERM)
    Stop {
        /// Solo Windows senza RCON: chiusura forzata (taskkill /F) SENZA salvataggio
        #[arg(long)]
        force: bool,
    },

    /// Mostra lo stato del server e la configurazione
    Status,

    /// Aggiorna la versione o il modloader mantenendo intatto il mondo
    Upgrade {
        /// Nuova versione di Minecraft (es. 26.4)
        #[arg(short = 'v', long)]
        version: Option<String>,

        /// Nuovo loader (vanilla, paper, purpur, fabric, forge, neoforge)
        #[arg(short = 'l', long)]
        loader: Option<String>,

        /// Crea un backup del mondo prima di procedere (default: true)
        #[arg(short = 'b', long)]
        backup: Option<bool>,

        /// Consente di tornare a una versione precedente (Minecraft NON supporta
        /// il downgrade dei mondi: usalo solo ripristinando un backup compatibile)
        #[arg(long)]
        allow_downgrade: bool,

        /// Procede anche se alcune mod/plugin non hanno una versione compatibile
        #[arg(long)]
        ignore_incompatible: bool,

        /// Lascia mod/plugin come sono invece di portarli alla nuova versione
        #[arg(long)]
        no_update_mods: bool,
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

    /// Apre GSMM come applicazione: pannello nel terminale (TUI) per gestire
    /// più server insieme, con la Web UI già attiva in parallelo.
    /// È anche ciò che parte con `gsmm` senza argomenti o dall'icona.
    App {
        /// Porta della Web UI (se occupata prova le successive)
        #[arg(short, long, default_value = "8080")]
        port: u16,

        /// Indirizzo di ascolto della Web UI (default: solo questa macchina)
        #[arg(short = 'H', long, default_value = "127.0.0.1")]
        host: String,

        /// Non avviare la Web UI
        #[arg(long)]
        no_web: bool,

        /// Apri subito l'interfaccia web nel browser
        #[arg(long)]
        open: bool,
    },

    /// Avvia l'interfaccia grafica Web
    Web {
        /// Porta su cui avviare il server web (default: 8080)
        #[arg(short, long, default_value = "8080")]
        port: u16,

        /// Indirizzo di ascolto (default: 127.0.0.1, solo questa macchina;
        /// usa 0.0.0.0 per renderla raggiungibile dalla LAN — traffico in chiaro)
        #[arg(short = 'H', long, default_value = "127.0.0.1")]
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

    /// RCON: comandi al server anche se avviato da un altro processo
    #[command(subcommand)]
    Rcon(RconCommands),
}

#[derive(Subcommand, Debug)]
pub enum RconCommands {
    /// Attiva RCON in server.properties con password casuale (riavvia il server)
    Enable,

    /// Esegue un comando Minecraft via RCON (es. gsmm rcon exec list)
    Exec {
        /// Comando da eseguire
        #[arg(required = true, trailing_var_arg = true)]
        command: Vec<String>,
    },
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

    /// Installa una o più mod (o plugin, su Paper/Purpur) da Modrinth
    Add {
        /// Nome o slug della mod (es. 'lithium', 'sodium')
        slugs: Vec<String>,
    },

    /// Elenca le mod attualmente installate
    List,

    /// Aggiorna mod/plugin installati alla versione più recente compatibile
    Update {
        /// Mostra gli aggiornamenti disponibili senza installarli
        #[arg(long)]
        check: bool,
    },

    /// Rimuove una mod/plugin installato
    Remove {
        /// Nome del file .jar o slug (es. lithium)
        filename: String,
    },
}
