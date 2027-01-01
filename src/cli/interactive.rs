use anyhow::Result;
use colored::*;
use inquire::{Confirm, Select, Text};
use std::path::Path;

use crate::core::config::{LoaderType, ServerConfig};
use crate::core::java::{detect_java_for_mc, get_recommended_java_version};
use crate::core::mcversion::FALLBACK_MC_VERSION;
use crate::downloader::install_loader;
use crate::downloader::mojang::MojangClient;

pub async fn run_interactive_wizard(server_dir: &Path) -> Result<ServerConfig> {
    println!(
        "{}",
        "\n═══════════════════════════════════════════════════════════"
            .cyan()
            .bold()
    );
    println!(
        "{}",
        "        🎮 GSMM - CONFIGURATORE SERVER MINECRAFT          "
            .green()
            .bold()
    );
    println!(
        "{}",
        "═══════════════════════════════════════════════════════════\n"
            .cyan()
            .bold()
    );
    println!(
        "{}",
        "Questo assistente ti guiderà nella creazione del server, passo dopo passo:".bright_black()
    );
    println!(
        "{}",
        "  1) scegli il tipo di server (mod o plugin)   2) la versione di Minecraft".bright_black()
    );
    println!(
        "{}",
        "  3) quanta RAM usare                          4) la porta e il nome".bright_black()
    );
    println!(
        "{}",
        "  5) (opzionale) mod da installare subito\n".bright_black()
    );
    println!(
        "{}",
        "💡 Non sai cosa scegliere? Premi Invio per accettare il consigliato in ogni domanda."
            .bright_black()
    );
    println!(
        "{}",
        "💡 A fine configurazione ti spiego anche come aprire la dashboard web.\n".bright_black()
    );

    // 1. Choose Loader
    let loader_options = vec![
        "Fabric (Consigliato per mod moderne e prestazioni ottime)",
        "Paper (Consigliato per plugin Spigot/Bukkit, server stabili)",
        "Vanilla (Server ufficiale Mojang pulito)",
        "NeoForge (Consigliato per mod complesse 1.20.4+)",
        "Forge (Mod complesse, versione legacy o moderna)",
        "Purpur (Fork di Paper ad altissime prestazioni)",
    ];

    let loader_choice =
        Select::new("Seleziona il tipo di Server / ModLoader:", loader_options).prompt()?;

    let loader = match loader_choice {
        opt if opt.starts_with("Fabric") => LoaderType::Fabric,
        opt if opt.starts_with("Paper") => LoaderType::Paper,
        opt if opt.starts_with("Vanilla") => LoaderType::Vanilla,
        opt if opt.starts_with("NeoForge") => LoaderType::NeoForge,
        opt if opt.starts_with("Forge") => LoaderType::Forge,
        opt if opt.starts_with("Purpur") => LoaderType::Purpur,
        _ => LoaderType::Fabric,
    };

    // 2. Choose Version
    let mojang_client = MojangClient::new();
    let default_versions = match mojang_client.get_releases().await {
        Ok(releases) => releases.into_iter().take(8).collect::<Vec<_>>(),
        Err(_) => vec![
            FALLBACK_MC_VERSION.to_string(),
            "1.21.11".to_string(),
            "1.21.1".to_string(),
            "1.20.1".to_string(),
        ],
    };

    let mut version_choices = default_versions;
    version_choices.push("Altra versione (scrivi a mano)".to_string());

    let version_select =
        Select::new("Seleziona la versione di Minecraft:", version_choices).prompt()?;

    let mc_version = if version_select.starts_with("Altra") {
        Text::new("Inserisci la versione di Minecraft (es. 26.4 o 1.21.1):")
            .with_default(FALLBACK_MC_VERSION)
            .prompt()?
    } else {
        version_select
    };

    // 3. RAM configuration
    let ram_options = vec![
        "2048 MB (2 GB - Leggero / Pochi giocatori)",
        "4096 MB (4 GB - Consigliato per Fabric / Paper)",
        "6144 MB (6 GB - Modpack medi)",
        "8192 MB (8 GB - Modpack pesanti)",
        "Personalizzata",
    ];

    let ram_choice = Select::new(
        "Quanta memoria RAM massima allocare al server?",
        ram_options,
    )
    .prompt()?;

    let ram_max_mb: u32 = if ram_choice.starts_with("Personalizzata") {
        let input = Text::new("Inserisci RAM massima in MB (es. 5120 per 5GB):")
            .with_default("4096")
            .prompt()?;
        input.parse().unwrap_or(4096)
    } else {
        match ram_choice {
            opt if opt.starts_with("2048") => 2048,
            opt if opt.starts_with("4096") => 4096,
            opt if opt.starts_with("6144") => 6144,
            opt if opt.starts_with("8192") => 8192,
            _ => 4096,
        }
    };

    let (ram_min_mb, ram_max_mb) = crate::core::config::normalize_ram(ram_max_mb);

    // 4. Server Port
    let port_str = Text::new("Porta del server:")
        .with_default("25565")
        .prompt()?;
    let port: u16 = port_str.parse().unwrap_or(25565);

    // 5. Server Name / MOTD
    let server_name = Text::new("Nome / Descrizione del Server (MOTD):")
        .with_default("Un fantastico server Minecraft GSMM")
        .prompt()?;

    // 6. Java detection
    println!("\n🔍 Controllo runtime Java nel sistema...");
    if let Err(e) = detect_java_for_mc(None, &mc_version) {
        println!(
            "{}",
            format!(
                "⚠️ {}\n   Il server richiede Java {}: installalo prima di avviarlo.",
                e,
                get_recommended_java_version(&mc_version)
            )
            .yellow()
        );
    }

    // 7. Mod/plugin iniziali da Modrinth (se il loader li supporta)
    let is_modded = loader.content_dir().is_some();
    let mut initial_mods = Vec::new();

    if is_modded {
        let want_mods = Confirm::new(&format!(
            "Vuoi aggiungere subito {} da Modrinth?",
            if loader.modrinth_project_type() == "plugin" {
                "dei plugin"
            } else {
                "delle mod"
            }
        ))
        .with_default(true)
        .prompt()?;

        if want_mods {
            let suggestions = match loader {
                LoaderType::Fabric => "lithium, ferrite-core, chunky",
                LoaderType::Forge => "modernfix, ferrite-core",
                LoaderType::Paper | LoaderType::Purpur => "chunky, luckperms",
                _ => "ferrite-core, chunky",
            };

            let mods_input =
                Text::new("Inserisci nomi/slug da installare (separati da virgola, es. chunky):")
                    .with_default(suggestions)
                    .prompt()?;

            for m in mods_input.split(',') {
                let trimmed = m.trim();
                if !trimmed.is_empty() {
                    initial_mods.push(trimmed.to_string());
                }
            }
        }
    }

    // EULA: chiedi conferma esplicita nel wizard
    let eula_ok =
        Confirm::new("Accetti l'EULA di Mojang? (obbligatoria per avviare un server Minecraft)")
            .with_default(false)
            .prompt()?;
    if !eula_ok {
        anyhow::bail!(
            "Per creare un server Minecraft devi accettare l'EULA di Mojang. Operazione annullata."
        );
    }

    println!(
        "\n{}",
        "🚀 Download e configurazione del server in corso..."
            .cyan()
            .bold()
    );

    // Execute Download
    let install = install_loader(&loader, &mc_version, server_dir, None).await?;

    // Install initial mods/plugins if any
    if !initial_mods.is_empty() {
        println!("\n📦 Download da Modrinth...");
        crate::cli::commands::install_initial_content(
            server_dir,
            &mc_version,
            &loader,
            &initial_mods.join(","),
        )
        .await;
    }

    // Save configurations
    ServerConfig::ensure_eula(server_dir).await?;
    ServerConfig::ensure_server_properties(server_dir, port, &server_name).await?;

    let auto_restart =
        Confirm::new("Riavviare automaticamente il server in caso di crash (modalità daemon)?")
            .with_default(true)
            .prompt()
            .unwrap_or(false);

    let webhook_input =
        Text::new("Webhook Discord per le notifiche (vuoto o s = nessuna notifica):")
            .prompt()
            .unwrap_or_default();
    let discord_webhook_url = {
        let trimmed = webhook_input.trim();
        if trimmed.is_empty()
            || trimmed.eq_ignore_ascii_case("s")
            || trimmed.eq_ignore_ascii_case("n")
        {
            None
        } else {
            Some(trimmed.to_string())
        }
    };

    let config = ServerConfig {
        name: server_name,
        mc_version: mc_version.clone(),
        loader,
        loader_version: None,
        server_jar: install.jar,
        java_path: None,
        ram_min_mb,
        ram_max_mb,
        port,
        jvm_args: ServerConfig::default().jvm_args,
        launch_args_file: install.launch_args_file,
        auto_restart,
        discord_webhook_url,
        stop_timeout_secs: crate::core::config::DEFAULT_STOP_TIMEOUT_SECS,
    };

    config.save_to_dir(server_dir).await?;

    println!(
        "\n{}",
        "═══════════════════════════════════════════════════════════"
            .green()
            .bold()
    );
    println!(
        "{}",
        "✨ SERVER PRONTO E CONFIGURATO CON SUCCESSO!"
            .green()
            .bold()
    );
    println!();
    println!("{}", "I PROSSIMI PASSI (in ordine):".cyan().bold());
    println!(
        "{}",
        "  ▶ 1. Prova il server:         gsmm start  (scrivi 'stop' nella console per fermarlo)"
            .white()
    );
    println!(
        "{}",
        "  ▶ 2. Apri la dashboard web:   gsmm web  (vedi la guida qui sotto)"
            .white()
            .bold()
    );
    println!(
        "{}",
        "  ▶ 3. Invita gli amici:        gsmm check  (mostra l'indirizzo da condividere)".white()
    );
    println!(
        "{}",
        "  ▶ 4. (Opzionale) mod:         gsmm mod add <nome>".white()
    );
    println!();
    crate::cli::commands::print_webui_guide();
    println!(
        "\n{}",
        "═══════════════════════════════════════════════════════════\n"
            .green()
            .bold()
    );

    Ok(config)
}

pub async fn run_upgrade_wizard(server_dir: &Path) -> Result<ServerConfig> {
    let config = ServerConfig::load_from_dir(server_dir).await?;

    // Come upgrade_server_core: niente riconfigurazione con il server acceso.
    if let Some(pid) = crate::core::process::running_java_pid(server_dir) {
        anyhow::bail!(
            "Il server risulta in esecuzione (PID {}). Arrestalo prima di aggiornare.",
            pid
        );
    }

    println!(
        "{}",
        "\n═══════════════════════════════════════════════════════════"
            .cyan()
            .bold()
    );
    println!(
        "{}",
        "        🔄 GSMM - AGGIORNAMENTO / RICONFIGURAZIONE        "
            .yellow()
            .bold()
    );
    println!(
        "{}",
        "═══════════════════════════════════════════════════════════"
            .cyan()
            .bold()
    );
    println!(
        "• Configurazione attuale: Minecraft {} ({})",
        config.mc_version.green(),
        config.loader.to_string().cyan()
    );
    println!(
        "• Memoria RAM attuale:    {} MB",
        config.ram_max_mb.to_string().yellow()
    );
    println!(
        "• Directory Mondo:        {}/ (verrà preservata)",
        crate::core::config::level_name(server_dir).green().bold()
    );
    println!("═══════════════════════════════════════════════════════════\n");

    // 1. Ask for safety backup
    let want_backup = Confirm::new("Vuoi creare una copia di backup del mondo prima di procedere?")
        .with_default(true)
        .prompt()?;

    // 2. Select / input new MC version
    let mojang_client = MojangClient::new();
    let default_versions = match mojang_client.get_releases().await {
        Ok(releases) => releases.into_iter().take(8).collect::<Vec<_>>(),
        Err(_) => vec![
            FALLBACK_MC_VERSION.to_string(),
            "1.21.11".to_string(),
            "1.21.1".to_string(),
        ],
    };

    let mut version_choices = default_versions;
    let current_opt = format!("Mantieni versione attuale ({})", config.mc_version);
    version_choices.insert(0, current_opt.clone());
    version_choices.push("Altra versione (scrivi a mano)".to_string());

    let version_select =
        Select::new("Seleziona la nuova versione di Minecraft:", version_choices).prompt()?;

    let new_mc_version = if version_select == current_opt {
        config.mc_version.clone()
    } else if version_select.starts_with("Altra") {
        Text::new("Inserisci la nuova versione di Minecraft:")
            .with_default(&config.mc_version)
            .prompt()?
    } else {
        version_select
    };

    let mut allow_downgrade = false;
    if crate::cli::commands::is_downgrade(&config.mc_version, &new_mc_version) {
        println!(
            "{}",
            format!(
                "⚠️  {} è PRECEDENTE a {}: Minecraft non supporta il downgrade dei mondi e il mondo può corrompersi.",
                new_mc_version, config.mc_version
            )
            .red()
            .bold()
        );
        allow_downgrade = Confirm::new(
            "Procedere comunque? (consigliato solo con un backup della vecchia versione)",
        )
        .with_default(false)
        .prompt()?;
        if !allow_downgrade {
            anyhow::bail!("Aggiornamento annullato.");
        }
    }

    // 3. Keep or change loader
    let loader_choices = vec![
        format!("Mantieni loader attuale ({})", config.loader),
        "Fabric".to_string(),
        "Paper".to_string(),
        "Vanilla".to_string(),
        "NeoForge".to_string(),
        "Forge".to_string(),
        "Purpur".to_string(),
    ];

    let loader_select = Select::new("Modloader del server:", loader_choices).prompt()?;

    let new_loader = if loader_select.starts_with("Mantieni") {
        config.loader.clone()
    } else {
        loader_select
            .parse::<LoaderType>()
            .unwrap_or(config.loader.clone())
    };

    // 4. Compatibilità mod/plugin
    let mut ignore_incompatible = false;
    let mut update_mods = true;
    match crate::cli::commands::content_update_plan(
        server_dir,
        &config,
        &new_mc_version,
        &new_loader,
    )
    .await
    {
        Ok(Some((_, plan))) => {
            crate::cli::commands::print_update_summary(&plan.summary, false);
            if plan.summary.has_changes() {
                update_mods = Confirm::new("Aggiornare anche mod/plugin?")
                    .with_default(true)
                    .prompt()?;
            }
            if !plan.summary.incompatible.is_empty() {
                ignore_incompatible = Confirm::new(
                    "Alcune mod non hanno una versione compatibile. Procedere lo stesso? (il server potrebbe non avviarsi finché non le rimuovi)",
                )
                .with_default(false)
                .prompt()?;
                if !ignore_incompatible {
                    anyhow::bail!("Aggiornamento annullato.");
                }
            }
        }
        Ok(None) => {}
        Err(e) => {
            println!(
                "{}",
                format!("⚠️  Impossibile controllare mod/plugin: {:#}", e).yellow()
            );
            ignore_incompatible =
                Confirm::new("Procedere senza controllare né aggiornare mod/plugin?")
                    .with_default(false)
                    .prompt()?;
            if !ignore_incompatible {
                anyhow::bail!("Aggiornamento annullato.");
            }
        }
    }

    // 5. Download e aggiornamento configurazione
    println!(
        "\n{}",
        format!(
            "🚀 Scaricamento server per MC {} ({})...",
            new_mc_version, new_loader
        )
        .cyan()
        .bold()
    );
    let report = crate::cli::commands::upgrade_server_core(
        server_dir,
        &new_mc_version,
        Some(new_loader),
        crate::cli::commands::UpgradeOptions {
            backup: want_backup,
            allow_downgrade,
            ignore_incompatible,
            update_mods,
        },
    )
    .await?;
    let config = ServerConfig::load_from_dir(server_dir).await?;

    if let Some(mods) = &report.mods {
        crate::cli::commands::print_update_summary(mods, true);
    }

    println!(
        "\n{}",
        "═══════════════════════════════════════════════════════════"
            .green()
            .bold()
    );
    println!("{}", format!("✨ {}", report.message).green().bold());
    println!(
        "• Per avviare il server aggiornato: {}",
        "gsmm start".white().bold()
    );
    println!(
        "{}",
        "═══════════════════════════════════════════════════════════\n"
            .green()
            .bold()
    );

    Ok(config)
}
