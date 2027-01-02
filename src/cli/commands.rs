use anyhow::{Context, Result};
use colored::*;
use std::collections::HashSet;
use std::path::Path;

use super::interactive::run_interactive_wizard;
use super::BackupCommands;
use super::{Commands, ModCommands, RconCommands, ServerCommands, ServiceCommands};
use crate::core::config::{LoaderType, ServerConfig};
use crate::core::process::ServerManager;
use crate::downloader::install_loader;
use crate::downloader::modrinth::{resolve_installed_file, InstallTarget, ModrinthClient};
use crate::downloader::modupdate::{plan_updates, StagedUpdate, UpdatePlan, UpdateSummary};
use crate::network::port_check::{generate_diagnostics_report, print_diagnostics_report};
use crate::registry::Registry;
use crate::web::server::start_web_server;

/// Guida per principianti: come accedere alla Web UI dopo aver creato un server.
/// Stampata a fine di `gsmm init` (sia wizard che diretto).
pub fn print_webui_guide() {
    println!(
        "{}",
        "─── 📖 PRIMA VOLTA? COME APRI LA DASHBOARD WEB ───"
            .cyan()
            .bold()
    );
    println!("{}", "  1. Nel terminale digita:  gsmm web".white());
    println!(
        "{}",
        "  2. Copia il TOKEN di accesso che compare a schermo (codice tipo 550e8400-e29b-...)"
            .white()
    );
    println!(
        "{}",
        "  3. Apri nel browser l'indirizzo indicato (di solito http://localhost:8080) e incolla il token"
            .white()
    );
    println!(
        "{}",
        "  ℹ Il token cambia a ogni avvio. Solo un dispositivo per volta può restare collegato."
            .bright_black()
    );
    println!(
        "{}",
        "  ℹ Dentro la Web UI trovi la tab '📖 Guida' con i passi dettagliati e le FAQ."
            .bright_black()
    );
    println!(
        "{}",
        "────────────────────────────────────────────────────────────".cyan()
    );
}

/// Apre la TUI; la cartella corrente diventa il server "di casa" se ne contiene uno.
async fn run_app_here(
    server_dir: &Path,
    port: u16,
    host: String,
    no_web: bool,
    open_web: bool,
) -> Result<()> {
    let default_dir = if ServerConfig::load_from_dir(server_dir).await.is_ok() {
        Some(server_dir.to_path_buf())
    } else {
        None
    };
    crate::app::run_app(crate::app::AppOptions {
        default_dir,
        port,
        host,
        no_web,
        open_web,
    })
    .await
}

pub async fn handle_command(cmd_opt: Option<Commands>, server_dir: &Path) -> Result<()> {
    match cmd_opt {
        None => {
            // `gsmm` da solo (o doppio clic sull'icona) apre l'applicazione
            if std::io::IsTerminal::is_terminal(&std::io::stdin()) {
                run_app_here(server_dir, 8080, "127.0.0.1".into(), false, false).await?;
            } else {
                println!(
                    "Usa '{}' per il pannello, '{}' per creare un server o '{}' per la guida.",
                    "gsmm app".green(),
                    "gsmm init".yellow(),
                    "gsmm --help".white()
                );
            }
        }
        Some(Commands::App {
            port,
            host,
            no_web,
            open,
        }) => {
            run_app_here(server_dir, port, host, no_web, open).await?;
        }
        Some(Commands::Init {
            version,
            loader,
            ram,
            mods,
            name,
        }) => {
            if version.is_none() && loader.is_none() {
                run_interactive_wizard(server_dir).await?;
            } else {
                let server_name = name.unwrap_or_else(|| {
                    server_dir
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("server")
                        .to_string()
                });
                init_server_core(
                    server_dir,
                    &server_name,
                    version,
                    loader.as_deref().unwrap_or("fabric"),
                    ram.unwrap_or(4096),
                    25565,
                    mods.as_deref(),
                )
                .await?;
                println!(
                    "{}",
                    "✓ Server inizializzato e configurato con successo!"
                        .green()
                        .bold()
                );
                println!();
                print_webui_guide();
            }
        }
        Some(Commands::Start { ram, daemon }) => {
            let mut config = ServerConfig::load_from_dir(server_dir).await?;
            if let Some(r) = ram {
                let (min, max) = crate::core::config::normalize_ram(r);
                config.ram_min_mb = min;
                config.ram_max_mb = max;
            }
            let manager = ServerManager::new();
            if daemon {
                manager.run_supervisor(server_dir, &config).await?;
            } else {
                manager.run_attached_cli(server_dir, &config).await?;
            }
        }
        Some(Commands::Stop { force }) => {
            stop_server_cli(server_dir, force).await?;
        }
        Some(Commands::Status) => {
            show_status_cli(server_dir).await?;
        }
        Some(Commands::Upgrade {
            version,
            loader,
            backup,
            allow_downgrade,
            ignore_incompatible,
            no_update_mods,
        }) => {
            if version.is_none() && loader.is_none() {
                super::interactive::run_upgrade_wizard(server_dir).await?;
            } else {
                let current_cfg = ServerConfig::load_from_dir(server_dir).await?;
                let target_version = version.unwrap_or(current_cfg.mc_version);
                let target_loader = if let Some(l) = loader {
                    Some(l.parse::<LoaderType>()?)
                } else {
                    None
                };
                let do_backup = backup.unwrap_or(true);
                let report = upgrade_server_core(
                    server_dir,
                    &target_version,
                    target_loader,
                    UpgradeOptions {
                        backup: do_backup,
                        allow_downgrade,
                        ignore_incompatible,
                        update_mods: !no_update_mods,
                    },
                )
                .await?;
                println!("{}", format!("✓ {}", report.message).green().bold());
                if let Some(mods) = &report.mods {
                    print_update_summary(mods, true);
                }
            }
        }
        Some(Commands::Backup(cmd)) => match cmd {
            BackupCommands::Create { keep } => {
                println!("Creazione copia di backup del mondo e configurazioni...");
                let bpath =
                    crate::core::backup::create_world_backup(server_dir, None, keep).await?;
                println!(
                    "{}",
                    format!("✓ Backup completato in: {}", bpath.display())
                        .green()
                        .bold()
                );
            }
            BackupCommands::List => {
                let backups = crate::core::backup::list_backups(server_dir).await?;
                if backups.is_empty() {
                    println!(
                        "{}",
                        "Nessun backup trovato. Creane uno con 'gsmm backup create'.".yellow()
                    );
                } else {
                    println!(
                        "📦 Backup disponibili in '{}':",
                        server_dir.join("backups").display()
                    );
                    for (name, size) in backups {
                        println!("  • {} ({:.1} MB)", name.green(), size);
                    }
                }
            }
            BackupCommands::Restore { file, yes } => {
                crate::core::backup::restore_world_backup(server_dir, Path::new(&file), yes)
                    .await?;
            }
        },
        Some(Commands::Mod(mod_cmd)) => match mod_cmd {
            ModCommands::Search { query, limit } => {
                search_mods_cli(&query, limit, server_dir).await?;
            }
            ModCommands::Add { slugs } => {
                add_mods_cli(&slugs, server_dir).await?;
            }
            ModCommands::List => {
                list_mods_cli(server_dir).await?;
            }
            ModCommands::Update { check } => {
                update_mods_cli(server_dir, check).await?;
            }
            ModCommands::Remove { filename } => {
                remove_mod_cli(&filename, server_dir).await?;
            }
        },
        Some(Commands::Check { port }) => {
            check_network_cli(port, server_dir).await?;
        }
        Some(Commands::Web {
            port,
            host,
            no_open,
        }) => {
            // Passa la dir corrente come server default solo se ha una config
            let maybe_dir = if ServerConfig::load_from_dir(server_dir).await.is_ok() {
                Some(server_dir)
            } else {
                None
            };
            start_web_server(maybe_dir, port, &host, !no_open).await?;
        }
        Some(Commands::Server(server_cmd)) => {
            handle_server_command(server_cmd, server_dir).await?;
        }
        Some(Commands::Service(service_cmd)) => {
            handle_service_command(service_cmd, server_dir).await?;
        }
        Some(Commands::Rcon(cmd)) => {
            handle_rcon_command(cmd, server_dir).await?;
        }
    }

    Ok(())
}

// ─── Server registry commands ─────────────────────────────────────────────────

async fn handle_server_command(cmd: ServerCommands, server_dir: &Path) -> Result<()> {
    match cmd {
        ServerCommands::List => {
            let reg = Registry::load()?;
            if reg.servers.is_empty() {
                println!(
                    "{}",
                    "Nessun server registrato. Usa 'gsmm server add <nome>' o 'gsmm init'."
                        .yellow()
                );
            } else {
                println!(
                    "{}",
                    "═══════════════════════════════════════════════════════════".cyan()
                );
                println!("{}", "   📋 SERVER REGISTRATI IN GSMM".green().bold());
                println!(
                    "{}",
                    "═══════════════════════════════════════════════════════════".cyan()
                );
                for entry in &reg.servers {
                    let exists = entry.path.exists();
                    let cfg = ServerConfig::load_from_dir(&entry.path).await.ok();
                    let version_info = cfg
                        .as_ref()
                        .map(|c| format!(" | MC {} ({})", c.mc_version, c.loader))
                        .unwrap_or_default();
                    let status_icon = if exists {
                        "✓".green()
                    } else {
                        "✗ (percorso non trovato)".red()
                    };
                    println!(
                        "  {} {} — {}{}",
                        status_icon,
                        entry.name.cyan().bold(),
                        entry.path.display(),
                        version_info.yellow()
                    );
                }
                println!(
                    "{}",
                    "═══════════════════════════════════════════════════════════".cyan()
                );
                println!("  Totale: {} server", reg.servers.len());
            }
        }
        ServerCommands::Add { name, path } => {
            let target = path.unwrap_or_else(|| server_dir.to_path_buf());
            if !target.exists() {
                anyhow::bail!("Il percorso '{}' non esiste.", target.display());
            }
            let mut reg = Registry::load()?;
            reg.register(&name, &target)?;
            println!(
                "{}",
                format!(
                    "✓ Server '{}' aggiunto al registro ({}).",
                    name,
                    target.display()
                )
                .green()
                .bold()
            );
        }
        ServerCommands::Remove { name } => {
            let mut reg = Registry::load()?;
            if reg.unregister(&name)? {
                println!(
                    "{}",
                    format!(
                        "✓ Server '{}' rimosso dal registro (i file non sono stati eliminati).",
                        name
                    )
                    .green()
                    .bold()
                );
            } else {
                anyhow::bail!("Server '{}' non trovato nel registro.", name);
            }
        }
    }
    Ok(())
}

// ─── Service commands ─────────────────────────────────────────────────────────

async fn handle_service_command(cmd: ServiceCommands, server_dir: &Path) -> Result<()> {
    match cmd {
        ServiceCommands::Install { name, bin } => {
            let service_name = if let Some(n) = name {
                n
            } else {
                ServerConfig::load_from_dir(server_dir)
                    .await
                    .map(|c| c.name.replace(' ', "-").to_lowercase())
                    .unwrap_or_else(|_| {
                        server_dir
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or("minecraft")
                            .to_string()
                    })
            };
            println!(
                "Installazione servizio di sistema per server '{}'...",
                service_name.cyan()
            );
            crate::service::install_service(server_dir, &service_name, bin.as_deref()).await?;
        }
        ServiceCommands::Uninstall { name } => {
            println!("Rimozione servizio di sistema '{}'...", name.cyan());
            crate::service::uninstall_service(&name).await?;
        }
        ServiceCommands::Status { name } => {
            crate::service::service_status(&name).await?;
        }
    }
    Ok(())
}

// ─── Stop / RCON ──────────────────────────────────────────────────────────────

/// Arresta un server avviato da un altro processo GSMM (attach, daemon o servizio).
async fn stop_server_cli(server_dir: &Path, force: bool) -> Result<()> {
    let timeout = ServerConfig::load_from_dir(server_dir)
        .await
        .map(|c| c.stop_timeout_secs)
        .unwrap_or(crate::core::config::DEFAULT_STOP_TIMEOUT_SECS);
    crate::core::process::stop_external(server_dir, timeout, force).await?;
    println!("{}", "✓ Server arrestato correttamente.".green().bold());
    Ok(())
}

async fn handle_rcon_command(cmd: RconCommands, server_dir: &Path) -> Result<()> {
    match cmd {
        RconCommands::Enable => {
            let port = ServerConfig::load_from_dir(server_dir)
                .await
                .map(|c| c.port)
                .unwrap_or(25565);
            if let Some(existing) = crate::core::rcon::RconSettings::from_server_dir(server_dir) {
                println!(
                    "{}",
                    format!("RCON è già attivo sulla porta {}.", existing.port).green()
                );
                return Ok(());
            }
            let rcon_port = crate::core::config::rcon_port_for(port);
            crate::core::config::set_properties(
                server_dir,
                &[
                    ("enable-rcon", "true".to_string()),
                    ("rcon.port", rcon_port.to_string()),
                    ("rcon.password", crate::core::rcon::random_password()),
                    ("broadcast-rcon-to-ops", "false".to_string()),
                ],
            )
            .await?;
            println!(
                "{}",
                format!(
                    "✓ RCON attivato sulla porta {} con password casuale. Riavvia il server per applicarlo.",
                    rcon_port
                )
                .green()
                .bold()
            );
            println!(
                "{}",
                "  ⚠ Non aprire questa porta sul router: serve solo a GSMM in locale.".yellow()
            );
        }
        RconCommands::Exec { command } => {
            let line = command.join(" ");
            let out = crate::core::rcon::exec(server_dir, &line).await?;
            if out.trim().is_empty() {
                println!("{}", "(nessuna risposta)".bright_black());
            } else {
                println!("{}", out);
            }
        }
    }
    Ok(())
}

/// Installa mod/plugin iniziali (init); gli errori non bloccano la creazione.
pub async fn install_initial_content(
    server_dir: &Path,
    mc_version: &str,
    loader: &LoaderType,
    list: &str,
) {
    let target = match InstallTarget::for_server(server_dir, mc_version, loader) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("{}", format!("⚠ {}", e).yellow());
            return;
        }
    };
    let modrinth = ModrinthClient::new();
    let mut installed = HashSet::new();
    for m in list.split(',').map(str::trim).filter(|m| !m.is_empty()) {
        match modrinth
            .install_mod_with_dependencies(m, &target, &mut installed)
            .await
        {
            Ok(files) => {
                for f in files {
                    println!("  ✓ Installato: {}", f.green());
                }
            }
            Err(e) => eprintln!(
                "{}",
                format!("✗ Impossibile installare '{}': {}", m, e).red()
            ),
        }
    }
}

/// Target Modrinth del server nella directory (mods/ o plugins/).
async fn server_target(server_dir: &Path) -> Result<(ServerConfig, InstallTarget)> {
    let config = ServerConfig::load_from_dir(server_dir).await?;
    let target = InstallTarget::for_server(server_dir, &config.mc_version, &config.loader)?;
    Ok((config, target))
}

// ─── Status / Search / Add / List / Remove ────────────────────────────────────

pub async fn show_status_cli(server_dir: &Path) -> Result<()> {
    let config = ServerConfig::load_from_dir(server_dir).await?;
    println!(
        "{}",
        "═══════════════════════════════════════════════════════════".cyan()
    );
    println!("  📋 STATO CONFIGURAZIONE SERVER GSMM");
    println!(
        "{}",
        "═══════════════════════════════════════════════════════════".cyan()
    );
    println!("• Nome:          {}", config.name.green());
    println!("• Versione MC:   {}", config.mc_version.yellow());
    println!("• ModLoader:     {}", config.loader.to_string().cyan());
    println!("• File Server:   {}", config.server_jar);
    println!("• Porta:         {}", config.port);
    println!(
        "• Memoria RAM:   {} MB min / {} MB max",
        config.ram_min_mb, config.ram_max_mb
    );

    if let Some(sub) = config.loader.content_dir() {
        if let Ok(installed) = ModrinthClient::list_installed_mods(&server_dir.join(sub)).await {
            println!("• Contenuti in {}/ ({}):", sub, installed.len());
            for m in installed {
                println!("  - {}", m);
            }
        }
    }
    match crate::core::process::running_java_pid(server_dir) {
        Some(pid) => println!("• Stato:         {} (PID {})", "in esecuzione".green(), pid),
        None => println!("• Stato:         {}", "fermo".yellow()),
    }
    println!(
        "{}",
        "═══════════════════════════════════════════════════════════".cyan()
    );
    Ok(())
}

pub async fn search_mods_cli(query: &str, limit: u32, server_dir: &Path) -> Result<()> {
    let (config, target) = server_target(server_dir).await?;
    let modrinth = ModrinthClient::new();
    println!(
        "Ricerca {} '{}' per MC {} ({})...",
        target.project_type,
        query,
        config.mc_version,
        target.loaders.join("/")
    );
    let results = modrinth.search(query, &target, limit).await?;
    if results.is_empty() {
        println!("Nessun risultato per '{}'.", query);
    } else {
        println!("\nRisultati trovati:");
        for hit in results {
            println!("• {} ({})", hit.title.green().bold(), hit.slug.cyan());
            println!("  ↳ {}", hit.description);
            println!("  ↳ Download totali: {}", hit.downloads);
        }
    }
    Ok(())
}

pub async fn add_mods_cli(slugs: &[String], server_dir: &Path) -> Result<()> {
    if slugs.is_empty() {
        anyhow::bail!("Specifica almeno uno slug o nome da installare.");
    }
    let (_, target) = server_target(server_dir).await?;
    let modrinth = ModrinthClient::new();
    let mut installed = HashSet::new();
    for slug in slugs {
        println!("\nDownload di '{}' da Modrinth...", slug);
        match modrinth
            .install_mod_with_dependencies(slug, &target, &mut installed)
            .await
        {
            Ok(files) => {
                for f in files {
                    println!("✓ Installato: {}", f.green());
                }
            }
            Err(e) => eprintln!("✗ Errore nell'installazione di '{}': {}", slug, e),
        }
    }
    Ok(())
}

pub async fn list_mods_cli(server_dir: &Path) -> Result<()> {
    let (_, target) = server_target(server_dir).await?;
    let mods = ModrinthClient::list_installed_mods(&target.dir).await?;
    println!(
        "\n📦 Installati in '{}' (totale: {}):",
        target.dir.display(),
        mods.len()
    );
    for m in mods {
        println!("• {}", m.green());
    }
    Ok(())
}

pub async fn remove_mod_cli(filename: &str, server_dir: &Path) -> Result<()> {
    let (_, target) = server_target(server_dir).await?;
    let path = resolve_installed_file(&target.dir, filename)?;
    tokio::fs::remove_file(&path).await?;
    println!(
        "✓ Rimosso: {}",
        path.file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .green()
    );
    Ok(())
}

pub async fn check_network_cli(port: Option<u16>, server_dir: &Path) -> Result<()> {
    let config_port = ServerConfig::load_from_dir(server_dir)
        .await
        .map(|c| c.port)
        .unwrap_or(25565);

    let check_port = port.unwrap_or(config_port);
    println!(
        "Verifica connettività di rete per la porta {}...",
        check_port
    );
    let report = generate_diagnostics_report(check_port).await;
    print_diagnostics_report(&report);
    Ok(())
}

/// Opzioni di `upgrade_server_core`.
#[derive(Debug, Clone, Copy)]
pub struct UpgradeOptions {
    pub backup: bool,
    pub allow_downgrade: bool,
    pub ignore_incompatible: bool,
    /// Porta mod/plugin alla versione giusta per il nuovo Minecraft.
    pub update_mods: bool,
}

/// true se `new_version` è precedente a `current` (downgrade del mondo).
pub fn is_downgrade(current: &str, new_version: &str) -> bool {
    matches!(
        crate::core::mcversion::compare(new_version, current),
        Some(std::cmp::Ordering::Less)
    )
}

/// Piano di aggiornamento di mod/plugin verso una nuova versione o loader.
/// `None` se non c'è nulla da aggiornare: Vanilla, oppure cambio di famiglia
/// (mods/ ↔ plugins/), dove i vecchi contenuti non verranno caricati.
pub async fn content_update_plan(
    server_dir: &Path,
    current: &ServerConfig,
    new_version: &str,
    new_loader: &LoaderType,
) -> Result<Option<(InstallTarget, UpdatePlan)>> {
    if current.loader.content_dir() != new_loader.content_dir() {
        return Ok(None);
    }
    let Ok(target) = InstallTarget::for_server(server_dir, new_version, new_loader) else {
        return Ok(None);
    };
    let plan = plan_updates(&ModrinthClient::new(), &target).await?;
    Ok(Some((target, plan)))
}

/// Esito di `upgrade_server_core`.
#[derive(Debug, Clone, serde::Serialize)]
pub struct UpgradeReport {
    pub message: String,
    /// Cosa è successo a mod/plugin (None: non c'era nulla da aggiornare).
    pub mods: Option<UpdateSummary>,
}

fn ensure_stopped(server_dir: &Path) -> Result<()> {
    if let Some(pid) = crate::core::process::running_java_pid(server_dir) {
        anyhow::bail!(
            "Il server risulta in esecuzione (PID {}). Arrestalo prima di aggiornare.",
            pid
        );
    }
    Ok(())
}

/// Cerca gli aggiornamenti delle mod per la versione attuale, senza installarli.
pub async fn check_mod_updates(server_dir: &Path) -> Result<UpdateSummary> {
    let (_, target) = server_target(server_dir).await?;
    Ok(plan_updates(&ModrinthClient::new(), &target).await?.summary)
}

/// Aggiorna mod/plugin alla versione più recente per il server attuale.
pub async fn update_mods_core(server_dir: &Path) -> Result<UpdateSummary> {
    ensure_stopped(server_dir)?;
    let (_, target) = server_target(server_dir).await?;
    let client = ModrinthClient::new();
    let plan = plan_updates(&client, &target).await?;
    let mut summary = plan.summary.clone();
    let staged = StagedUpdate::download(&client, server_dir, &target, plan).await?;
    let committed = staged.commit(server_dir)?;
    summary.old_files_dir = committed.old_dir.map(|p| p.display().to_string());
    Ok(summary)
}

/// Stampa il riepilogo; `done` = aggiornamento già eseguito.
pub fn print_update_summary(s: &UpdateSummary, done: bool) {
    for u in &s.updated {
        println!(
            "  {} {} → {}",
            if done { "✓" } else { "•" },
            u.old_file,
            u.new_file.green()
        );
    }
    for a in &s.added {
        println!("  + {} (nuova dipendenza richiesta)", a.green());
    }
    if !s.up_to_date.is_empty() {
        println!("  = Già aggiornati: {}", s.up_to_date.len());
    }
    let warn = |title: &str, list: &[String]| {
        if !list.is_empty() {
            println!("{}", format!("  ⚠ {}: {}", title, list.join(", ")).yellow());
        }
    };
    warn("Nessuna versione compatibile", &s.incompatible);
    warn("Saltati", &s.skipped);
    warn("Non su Modrinth, da controllare a mano", &s.unknown);
    if let Some(d) = &s.old_files_dir {
        println!("  ℹ I vecchi file sono in {}", d);
    }
}

pub async fn update_mods_cli(server_dir: &Path, check_only: bool) -> Result<()> {
    println!("Controllo degli aggiornamenti su Modrinth...");
    let summary = if check_only {
        check_mod_updates(server_dir).await?
    } else {
        update_mods_core(server_dir).await?
    };
    if !summary.has_changes() {
        println!("{}", "✓ Nessun aggiornamento disponibile.".green());
    } else if check_only {
        println!("Aggiornamenti disponibili:");
    } else {
        println!("{}", "✓ Mod/plugin aggiornati:".green().bold());
    }
    print_update_summary(&summary, !check_only);
    if check_only && summary.has_changes() {
        println!("Per installarli, a server spento: gsmm mod update");
    }
    Ok(())
}

pub async fn upgrade_server_core(
    server_dir: &Path,
    new_version: &str,
    new_loader: Option<LoaderType>,
    opts: UpgradeOptions,
) -> Result<UpgradeReport> {
    let mut config = ServerConfig::load_from_dir(server_dir).await?;

    // Prima di tutto: niente upgrade (né backup senza save-off) col server acceso,
    // qualunque processo GSMM lo stia gestendo.
    ensure_stopped(server_dir)?;

    if is_downgrade(&config.mc_version, new_version) && !opts.allow_downgrade {
        anyhow::bail!(
            "{} è precedente alla versione attuale {}: Minecraft non supporta il downgrade dei mondi (rischio di corruzione). Ripristina un backup compatibile, oppure usa --allow-downgrade se sai cosa stai facendo.",
            new_version,
            config.mc_version
        );
    }

    let loader = new_loader.unwrap_or_else(|| config.loader.clone());

    let content = match content_update_plan(server_dir, &config, new_version, &loader).await {
        Ok(c) => c,
        // Cambiare versione senza sapere se le mod reggono può bloccare il
        // server dopo che il mondo è già stato convertito: meglio fermarsi.
        Err(e) if !opts.ignore_incompatible => {
            return Err(e.context(
                "Impossibile controllare mod/plugin su Modrinth: riprova più tardi, oppure usa --ignore-incompatible per procedere senza controllo",
            ));
        }
        Err(e) => {
            println!(
                "{}",
                format!("⚠ Mod/plugin non controllati né aggiornati: {}", e).yellow()
            );
            None
        }
    };
    if let Some((_, plan)) = content
        .as_ref()
        .filter(|(_, p)| !p.summary.incompatible.is_empty())
    {
        let list = plan.summary.incompatible.join(", ");
        if !opts.ignore_incompatible {
            anyhow::bail!(
                "Queste mod/plugin non hanno una versione per MC {} ({}): {}. Rimuovile, oppure usa --ignore-incompatible.",
                new_version,
                loader,
                list
            );
        }
        println!(
            "{}",
            format!(
                "⚠ Contenuti senza versione compatibile (lasciati come sono): {}",
                list
            )
            .yellow()
        );
    }
    if let (Some(old), Some(new)) = (config.loader.content_dir(), loader.content_dir()) {
        if old != new && server_dir.join(old).exists() {
            println!(
                "{}",
                format!(
                    "⚠ Cambio loader: i contenuti in {}/ non verranno caricati da {} (usa {}/).",
                    old, loader, new
                )
                .yellow()
            );
        }
    }

    if opts.backup {
        println!("Creazione copia di backup del mondo...");
        let bpath = crate::core::backup::create_world_backup(
            server_dir,
            None,
            crate::core::backup::DEFAULT_KEEP,
        )
        .await?;
        println!(
            "{}",
            format!("✓ Backup del mondo salvato in: {}", bpath.display()).green()
        );
    }

    // Mod/plugin scaricati, verificati e scambiati PRIMA di toccare il server:
    // se lo scambio fallisce non è cambiato nulla, se fallisce il resto si annulla.
    let client = ModrinthClient::new();
    let staged = match content {
        Some((target, plan)) if opts.update_mods => {
            let summary = plan.summary.clone();
            if summary.has_changes() {
                println!("Scaricamento mod/plugin per MC {}...", new_version);
            }
            let staged = StagedUpdate::download(&client, server_dir, &target, plan)
                .await
                .context("Aggiornamento di mod/plugin non riuscito, server non modificato")?;
            let committed = staged.commit(server_dir)?;
            Some((staged, committed, summary))
        }
        _ => None,
    };

    println!("Scaricamento server per MC {} ({loader})...", new_version);
    let install_and_save = async {
        let install = install_loader(
            &loader,
            new_version,
            server_dir,
            config.java_path.as_deref(),
        )
        .await?;
        config.mc_version = new_version.to_string();
        config.loader = loader.clone();
        config.server_jar = install.jar;
        config.launch_args_file = install.launch_args_file;
        config.save_to_dir(server_dir).await
    };
    // Ctrl+C durante il download: annulla anche lo scambio delle mod.
    let installed = tokio::select! {
        r = install_and_save => r,
        Ok(()) = tokio::signal::ctrl_c() => Err(anyhow::anyhow!("Aggiornamento interrotto.")),
    };

    let mods = match (staged, installed) {
        (Some((_staged, committed, _)), Err(e)) => {
            let lost = committed.rollback();
            if lost.is_empty() {
                return Err(e);
            }
            return Err(e.context(format!(
                "Mod/plugin non tornati al loro posto: {}",
                lost.join(", ")
            )));
        }
        (Some((_, committed, mut summary)), Ok(_)) => {
            summary.old_files_dir = committed.old_dir.map(|p| p.display().to_string());
            Some(summary)
        }
        (None, r) => {
            r?;
            None
        }
    };

    Ok(UpgradeReport {
        message: format!(
            "Server aggiornato con successo a Minecraft {} ({}) preservando il mondo!",
            config.mc_version, config.loader
        ),
        mods,
    })
}

pub async fn handle_console_input(
    input: &str,
    server_dir: &Path,
    manager: Option<&ServerManager>,
) -> Result<bool> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Ok(false);
    }

    let gsmm_args: Option<Vec<&str>> = if let Some(stripped) = trimmed.strip_prefix("gsmm ") {
        Some(stripped.split_whitespace().collect())
    } else if let Some(stripped) = trimmed.strip_prefix('!') {
        Some(stripped.split_whitespace().collect())
    } else if matches!(trimmed, "gsmm" | "!help" | "gsmm help") {
        Some(vec!["help"])
    } else {
        None
    };

    if let Some(args) = gsmm_args {
        if args.is_empty() || args[0] == "help" {
            println!(
                "{}",
                "═══════════════════════════════════════════════════════════".cyan()
            );
            println!(
                "{}",
                "   🛠️  COMANDI GSMM DISPONIBILI NELLA CONSOLE LIVE        "
                    .green()
                    .bold()
            );
            println!(
                "{}",
                "═══════════════════════════════════════════════════════════".cyan()
            );
            println!(
                "• {} o {}       - Mostra IP pubblico, LAN e stato porta",
                "!check".yellow(),
                "gsmm check".yellow()
            );
            println!(
                "• {} o {}      - Mostra utilizzo CPU, RAM e stato in tempo reale",
                "!status".yellow(),
                "gsmm status".yellow()
            );
            println!(
                "• {} o {}      - Crea un backup istantaneo del mondo",
                "!backup".yellow(),
                "gsmm backup".yellow()
            );
            println!(
                "• {} <nome>     - Cerca mod su Modrinth",
                "!mod search".yellow()
            );
            println!(
                "• {} <mod1> <mod2> - Installa mod da Modrinth nella cartella mods",
                "!mod add".yellow()
            );
            println!(
                "• {}           - Elenca le mod installate",
                "!mod list".yellow()
            );
            println!(
                "• {}         - Controlla se ci sono aggiornamenti per le mod",
                "!mod update".yellow()
            );
            println!(
                "• {} <file>        - Rimuove una mod",
                "!mod remove".yellow()
            );
            println!(
                "• {}                - Arresta il server Minecraft",
                "stop".red()
            );
            println!(
                "{}",
                "═══════════════════════════════════════════════════════════".cyan()
            );
            println!("{}", "(Tutti gli altri comandi come 'op', 'say', 'gamemode' vengono inviati a Minecraft)\n".white());
            return Ok(true);
        }

        match args[0] {
            "check" | "ip" => {
                let _ = check_network_cli(None, server_dir).await;
                return Ok(true);
            }
            "status" => {
                if let Some(mgr) = manager {
                    if let Ok(config) = ServerConfig::load_from_dir(server_dir).await {
                        let stats = mgr.get_stats(Some(config.ram_max_mb)).await;
                        println!(
                            "{}",
                            "═══════════════════════════════════════════════════════════".cyan()
                        );
                        println!("  📊 RISORSE SERVER IN TEMPO REALE");
                        println!(
                            "{}",
                            "═══════════════════════════════════════════════════════════".cyan()
                        );
                        if let Some(pid) = stats.pid {
                            println!(
                                "• Stato:         {} (PID: {})",
                                "🟢 Online".green().bold(),
                                pid
                            );
                        } else {
                            println!("• Stato:         {}", "🟢 Online".green().bold());
                        }
                        println!("• Uptime:        {}", stats.format_uptime().yellow());
                        println!(
                            "• Utilizzo CPU:  {}%",
                            format!("{:.1}", stats.cpu_percent).cyan().bold()
                        );
                        if let Some(pct) = stats.memory_percent {
                            println!(
                                "• RAM Reale:     {} MB / {} MB ({}%)",
                                stats.memory_mb,
                                config.ram_max_mb,
                                format!("{:.1}", pct).green().bold()
                            );
                        } else {
                            println!("• RAM Reale:     {} MB", stats.memory_mb);
                        }
                        println!(
                            "{}",
                            "═══════════════════════════════════════════════════════════".cyan()
                        );
                    } else {
                        let _ = show_status_cli(server_dir).await;
                    }
                } else {
                    let _ = show_status_cli(server_dir).await;
                }
                return Ok(true);
            }
            "stop" => {
                if let Some(mgr) = manager {
                    println!("{}", "Arresto del server in corso...".yellow());
                    if let Err(e) = mgr.stop().await {
                        eprintln!("✗ Errore durante l'arresto: {}", e);
                    } else {
                        println!("{}", "✓ Server arrestato correttamente.".green().bold());
                    }
                } else {
                    println!(
                        "{}",
                        "Il comando 'stop' è disponibile solo dalla console live (gsmm start) o dalla Web UI. Usa 'gsmm stop'."
                            .yellow()
                    );
                }
                return Ok(true);
            }
            "backup" => {
                println!("Creazione backup del mondo in corso...");
                match crate::core::backup::create_world_backup(
                    server_dir,
                    manager,
                    crate::core::backup::DEFAULT_KEEP,
                )
                .await
                {
                    Ok(p) => println!(
                        "{}",
                        format!("✓ Backup creato in: {}", p.display())
                            .green()
                            .bold()
                    ),
                    Err(e) => eprintln!("✗ Errore nella creazione del backup: {}", e),
                }
                return Ok(true);
            }
            "mod" => {
                if args.len() < 2 {
                    println!(
                        "Usa: !mod search <nome>, !mod add <slug>, !mod list, !mod update, !mod remove <file>"
                    );
                    return Ok(true);
                }
                match args[1] {
                    "search" => {
                        let q = args[2..].join(" ");
                        let _ = search_mods_cli(&q, 5, server_dir).await;
                    }
                    "add" => {
                        let slugs: Vec<String> = args[2..].iter().map(|s| s.to_string()).collect();
                        let _ = add_mods_cli(&slugs, server_dir).await;
                        println!("{}", "💡 Nota: i file sono in mods/ (o plugins/ su Paper/Purpur) e verranno caricati al prossimo riavvio del server.".yellow());
                    }
                    "list" => {
                        let _ = list_mods_cli(server_dir).await;
                    }
                    // A server acceso i jar sono in uso: qui si controlla soltanto.
                    "update" => {
                        if let Err(e) = update_mods_cli(server_dir, true).await {
                            eprintln!("✗ {:#}", e);
                        }
                    }
                    "remove" | "rm" => {
                        if let Some(file) = args.get(2) {
                            let _ = remove_mod_cli(file, server_dir).await;
                        } else {
                            println!("Specifica il nome del file da rimuovere.");
                        }
                    }
                    other => {
                        println!(
                            "Sottocomando mod sconosciuto: '{}'. Usa: search, add, list, update, remove",
                            other
                        );
                    }
                }
                return Ok(true);
            }
            other => {
                println!(
                    "Comando GSMM '{}' non riconosciuto. Digita '!help' per la lista dei comandi.",
                    other
                );
                return Ok(true);
            }
        }
    }

    Ok(false)
}

/// Crea e configura un nuovo server in `server_dir` (usata da `gsmm init`
/// non interattivo e dalla Web UI). Scarica il loader, accetta l'EULA, crea
/// server.properties, salva .gsmm.json e registra il server.
pub async fn init_server_core(
    server_dir: &Path,
    server_name: &str,
    version: Option<String>,
    loader: &str,
    ram_mb: u32,
    port: u16,
    mods: Option<&str>,
) -> Result<ServerConfig> {
    let mc_version = match version {
        Some(v) => v,
        None => crate::downloader::latest_release_or_fallback().await,
    };
    // Un loader errato DEVE fallire, non degradare silenziosamente a Fabric
    let loader_enum = loader.parse::<LoaderType>().map_err(|e| {
        eprintln!("{}", format!("⚠ {}", e).yellow());
        e
    })?;
    let (ram_min_mb, ram_max_mb) = crate::core::config::normalize_ram(ram_mb);

    println!(
        "Configurazione server automatica (Versione: {}, Loader: {})...",
        mc_version, loader_enum
    );
    tokio::fs::create_dir_all(server_dir).await?;

    let install = install_loader(&loader_enum, &mc_version, server_dir, None).await?;

    if let Some(mod_list) = mods {
        install_initial_content(server_dir, &mc_version, &loader_enum, mod_list).await;
    }

    ServerConfig::ensure_eula(server_dir).await?;
    println!(
        "{}",
        "ℹ EULA Mojang accettata automaticamente in eula.txt (eliminala per rifiutare)."
            .bright_black()
    );
    ServerConfig::ensure_server_properties(server_dir, port, "Minecraft Server GSMM").await?;

    let config = ServerConfig {
        name: server_name.to_string(),
        mc_version,
        loader: loader_enum,
        loader_version: None,
        server_jar: install.jar,
        java_path: None,
        ram_min_mb,
        ram_max_mb,
        port,
        jvm_args: ServerConfig::default().jvm_args,
        launch_args_file: install.launch_args_file,
        auto_restart: true,
        discord_webhook_url: None,
        stop_timeout_secs: crate::core::config::DEFAULT_STOP_TIMEOUT_SECS,
    };
    config.save_to_dir(server_dir).await?;

    if let Ok(mut reg) = Registry::load() {
        let _ = reg.register(server_name, server_dir);
        println!(
            "{}",
            format!(
                "✓ Server '{}' registrato nel registro globale.",
                server_name
            )
            .cyan()
        );
    }
    Ok(config)
}
