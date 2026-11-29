use anyhow::Result;
use colored::*;
use std::collections::HashSet;
use std::path::Path;

use super::interactive::run_interactive_wizard;
use super::BackupCommands;
use super::{Commands, ModCommands, ServerCommands, ServiceCommands};
use crate::core::config::{LoaderType, ServerConfig};
use crate::core::process::ServerManager;
use crate::downloader::fabric::FabricClient;
use crate::downloader::forge::ForgeClient;
use crate::downloader::modrinth::ModrinthClient;
use crate::downloader::mojang::MojangClient;
use crate::downloader::neoforge::NeoForgeClient;
use crate::downloader::papermc::PaperClient;
use crate::downloader::purpur::PurpurClient;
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

pub async fn handle_command(cmd_opt: Option<Commands>, server_dir: &Path) -> Result<()> {
    match cmd_opt {
        None => {
            let config_res = ServerConfig::load_from_dir(server_dir).await;
            if config_res.is_ok() {
                println!(
                    "Server già configurato in questa directory: {}",
                    server_dir.display()
                );
                println!(
                    "Digita '{}' per avviare il server, o '{}' per l'interfaccia web.",
                    "gsmm start".green(),
                    "gsmm web".cyan()
                );
                println!(
                    "Digita '{}' per riconfigurare o '{}' per la guida.",
                    "gsmm init".yellow(),
                    "gsmm --help".white()
                );
            } else {
                run_interactive_wizard(server_dir).await?;
            }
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
                let mc_version = version.unwrap_or_else(|| "1.21.1".to_string());
                // Un loader errato DEVE fallire, non degradare silenziosamente a Fabric
                let loader_str_opt = loader.as_deref().unwrap_or("fabric");
                let loader_enum = loader_str_opt.parse::<LoaderType>().map_err(|e| {
                    eprintln!("{}", format!("⚠ {}", e).yellow());
                    e
                })?;

                let ram_max_mb = ram.unwrap_or(4096);
                let ram_min_mb = (ram_max_mb / 2).max(1024);

                let server_name = name.unwrap_or_else(|| {
                    server_dir
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("server")
                        .to_string()
                });

                println!(
                    "Configurazione server automatica (Versione: {}, Loader: {})...",
                    mc_version, loader_enum
                );

                let loader_str = loader_enum.to_string().to_lowercase();
                let install = match loader_enum {
                    LoaderType::Vanilla => {
                        let client = MojangClient::new();
                        client.download_server(&mc_version, server_dir).await?
                    }
                    LoaderType::Paper => {
                        let client = PaperClient::new(&loader_str);
                        client
                            .download_latest_build(&mc_version, server_dir)
                            .await?
                    }
                    LoaderType::Purpur => {
                        let client = PurpurClient::new();
                        client
                            .download_latest_build(&mc_version, server_dir)
                            .await?
                    }
                    LoaderType::Fabric => {
                        let client = FabricClient::new();
                        client.download_server(&mc_version, server_dir).await?
                    }
                    LoaderType::NeoForge => {
                        let client = NeoForgeClient::new();
                        client
                            .download_and_install(&mc_version, server_dir, None)
                            .await?
                    }
                    LoaderType::Forge => {
                        let client = ForgeClient::new();
                        client
                            .download_and_install(&mc_version, server_dir, None)
                            .await?
                    }
                };

                if let Some(mod_list) = mods {
                    let modrinth = ModrinthClient::new();
                    let mods_dir = server_dir.join("mods");
                    let mut installed = HashSet::new();
                    for m in mod_list.split(',') {
                        let trimmed = m.trim();
                        if !trimmed.is_empty() {
                            if let Err(e) = modrinth
                                .install_mod_with_dependencies(
                                    trimmed,
                                    &mc_version,
                                    &loader_str,
                                    &mods_dir,
                                    &mut installed,
                                )
                                .await
                            {
                                eprintln!(
                                    "{}",
                                    format!("✗ Impossibile installare '{}': {}", trimmed, e).red()
                                );
                            }
                        }
                    }
                }

                ServerConfig::ensure_eula(server_dir).await?;
                println!("{}", "ℹ EULA Mojang accettata automaticamente in eula.txt (eliminala per rifiutare).".bright_black());
                ServerConfig::ensure_server_properties(server_dir, 25565, "Minecraft Server GSMM")
                    .await?;

                let config = ServerConfig {
                    name: server_name.clone(),
                    mc_version,
                    loader: loader_enum,
                    loader_version: None,
                    server_jar: install.jar,
                    java_path: None,
                    ram_min_mb,
                    ram_max_mb,
                    port: 25565,
                    jvm_args: ServerConfig::default().jvm_args,
                    launch_args_file: install.launch_args_file,
                    auto_restart: true,
                    discord_webhook_url: None,
                };
                config.save_to_dir(server_dir).await?;

                // Auto-registra nel registro globale
                if let Ok(mut reg) = Registry::load() {
                    let _ = reg.register(&server_name, server_dir);
                    println!(
                        "{}",
                        format!(
                            "✓ Server '{}' registrato nel registro globale.",
                            server_name
                        )
                        .cyan()
                    );
                }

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
                config.ram_max_mb = r;
                config.ram_min_mb = (r / 2).max(1024);
            }
            let manager = ServerManager::new();
            if daemon {
                manager.run_supervisor(server_dir, &config).await?;
            } else {
                manager.run_attached_cli(server_dir, &config).await?;
            }
        }
        Some(Commands::Stop) => {
            stop_server_cli(server_dir).await?;
        }
        Some(Commands::Status) => {
            show_status_cli(server_dir).await?;
        }
        Some(Commands::Upgrade {
            version,
            loader,
            backup,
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
                let res_msg =
                    upgrade_server_core(server_dir, &target_version, target_loader, do_backup)
                        .await?;
                println!("{}", format!("✓ {}", res_msg).green().bold());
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

// ─── Stop via lock file ───────────────────────────────────────────────────────

/// Arresta un server avviato da un altro processo GSMM (attach, daemon o servizio),
/// leggendo il PID Java dal lock file e inviando SIGTERM (shutdown hook JVM = salvataggio mondo).
async fn stop_server_cli(server_dir: &Path) -> Result<()> {
    let lock_path = server_dir.join(crate::core::process::LOCK_FILE_NAME);
    if !lock_path.exists() {
        anyhow::bail!(
            "Nessun server GSMM risulta avviato in questa directory (lock file assente)."
        );
    }
    let content = tokio::fs::read_to_string(&lock_path)
        .await
        .unwrap_or_default();
    let pid: u32 = content
        .split_whitespace()
        .next()
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| anyhow::anyhow!("Lock file non valido."))?;

    if !crate::core::metrics::process_alive(pid) {
        let _ = tokio::fs::remove_file(&lock_path).await;
        anyhow::bail!("Lock obsoleto: nessun processo attivo (rimosso).");
    }

    // Difesa dal PID recycling: non inviare mai SIGTERM a un processo che non è
    // una JVM (il PID potrebbe essere stato riciclato da un altro programma).
    if !crate::core::metrics::pid_is_java(pid) {
        let _ = tokio::fs::remove_file(&lock_path).await;
        anyhow::bail!(
            "Lock obsoleto: il PID {} è vivo ma non è un processo Java (lock rimosso).",
            pid
        );
    }

    println!(
        "Invio segnale di arresto al server (PID {})...",
        pid.to_string().cyan()
    );

    #[cfg(unix)]
    {
        // SIGTERM: la JVM esegue gli shutdown hook (salvataggio del mondo) ed esce
        let _ = std::process::Command::new("kill")
            .arg(pid.to_string())
            .status();
    }
    #[cfg(windows)]
    {
        let _ = tokio::process::Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/F"])
            .status()
            .await;
    }

    for _ in 0..60 {
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        if !crate::core::metrics::process_alive(pid) {
            let _ = tokio::fs::remove_file(&lock_path).await;
            println!("{}", "✓ Server arrestato correttamente.".green().bold());
            return Ok(());
        }
    }

    anyhow::bail!(
        "Il server non si è arrestato entro 30 secondi: verifica manualmente il PID {}.",
        pid
    );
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

    let mods_dir = server_dir.join("mods");
    if let Ok(installed_mods) = ModrinthClient::list_installed_mods(&mods_dir).await {
        println!("• Mod installate ({}):", installed_mods.len());
        for m in installed_mods {
            println!("  - {}", m);
        }
    }
    println!(
        "{}",
        "═══════════════════════════════════════════════════════════".cyan()
    );
    Ok(())
}

pub async fn search_mods_cli(query: &str, limit: u32, server_dir: &Path) -> Result<()> {
    let config = ServerConfig::load_from_dir(server_dir).await?;
    let loader_str = config.loader.to_string().to_lowercase();
    let modrinth = ModrinthClient::new();
    println!(
        "Ricerca mod '{}' per MC {} (loader: {})...",
        query, config.mc_version, loader_str
    );
    let results = modrinth
        .search_mods(query, Some(&config.mc_version), Some(&loader_str), limit)
        .await?;
    if results.is_empty() {
        println!("Nessuna mod trovata per '{}'.", query);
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
        anyhow::bail!("Specifica almeno uno slug o nome di mod da installare.");
    }
    let config = ServerConfig::load_from_dir(server_dir).await?;
    let loader_str = config.loader.to_string().to_lowercase();
    let modrinth = ModrinthClient::new();
    let mods_dir = server_dir.join("mods");
    let mut installed = HashSet::new();
    for slug in slugs {
        println!("\nDownload di '{}' da Modrinth...", slug);
        match modrinth
            .install_mod_with_dependencies(
                slug,
                &config.mc_version,
                &loader_str,
                &mods_dir,
                &mut installed,
            )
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
    let mods_dir = server_dir.join("mods");
    let mods = ModrinthClient::list_installed_mods(&mods_dir).await?;
    println!(
        "\n📦 Mod installate in '{}' (totale: {}):",
        mods_dir.display(),
        mods.len()
    );
    for m in mods {
        println!("• {}", m.green());
    }
    Ok(())
}

pub async fn remove_mod_cli(filename: &str, server_dir: &Path) -> Result<()> {
    let mods_dir = server_dir.join("mods");
    let file_path = mods_dir.join(filename);
    if file_path.exists() {
        tokio::fs::remove_file(&file_path).await?;
        println!("✓ Rimossa mod: {}", filename.green());
    } else {
        let with_jar = mods_dir.join(format!("{}.jar", filename));
        if with_jar.exists() {
            tokio::fs::remove_file(&with_jar).await?;
            println!("✓ Rimossa mod: {}.jar", filename.green());
        } else {
            anyhow::bail!(
                "File mod '{}' non trovato in {}",
                filename,
                mods_dir.display()
            );
        }
    }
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

pub async fn upgrade_server_core(
    server_dir: &Path,
    new_version: &str,
    new_loader: Option<LoaderType>,
    do_backup: bool,
) -> Result<String> {
    if do_backup {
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

    let mut config = ServerConfig::load_from_dir(server_dir).await?;

    // Non aggiornare con il server in esecuzione (via lock file)
    let lock_path = server_dir.join(crate::core::process::LOCK_FILE_NAME);
    if lock_path.exists() {
        let content = tokio::fs::read_to_string(&lock_path)
            .await
            .unwrap_or_default();
        if let Some(pid) = content
            .split_whitespace()
            .next()
            .and_then(|s| s.parse::<u32>().ok())
        {
            if pid != std::process::id() && crate::core::metrics::process_alive(pid) {
                anyhow::bail!(
                    "Il server risulta in esecuzione (PID {}). Arrestalo prima di aggiornare.",
                    pid
                );
            }
        }
    }

    let loader = new_loader.unwrap_or(config.loader);
    let loader_str = loader.to_string().to_lowercase();

    println!("Scaricamento server per MC {} ({loader})...", new_version);
    let install = match loader {
        LoaderType::Vanilla => {
            let client = MojangClient::new();
            client.download_server(new_version, server_dir).await?
        }
        LoaderType::Paper => {
            let client = PaperClient::new(&loader_str);
            client
                .download_latest_build(new_version, server_dir)
                .await?
        }
        LoaderType::Purpur => {
            let client = PurpurClient::new();
            client
                .download_latest_build(new_version, server_dir)
                .await?
        }
        LoaderType::Fabric => {
            let client = FabricClient::new();
            client.download_server(new_version, server_dir).await?
        }
        LoaderType::NeoForge => {
            let client = NeoForgeClient::new();
            client
                .download_and_install(new_version, server_dir, None)
                .await?
        }
        LoaderType::Forge => {
            let client = ForgeClient::new();
            client
                .download_and_install(new_version, server_dir, None)
                .await?
        }
    };

    config.mc_version = new_version.to_string();
    config.loader = loader;
    config.server_jar = install.jar;
    config.launch_args_file = install.launch_args_file;
    config.save_to_dir(server_dir).await?;

    Ok(format!(
        "Server aggiornato con successo a Minecraft {} ({}) preservando il mondo!",
        config.mc_version, config.loader
    ))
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
                        "Usa: !mod search <nome>, !mod add <slug>, !mod list, !mod remove <file>"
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
                        println!("{}", "💡 Nota: Le mod sono state scaricate in mods/. Verranno caricate al prossimo riavvio del server.".yellow());
                    }
                    "list" => {
                        let _ = list_mods_cli(server_dir).await;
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
                            "Sottocomando mod sconosciuto: '{}'. Usa: search, add, list, remove",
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
