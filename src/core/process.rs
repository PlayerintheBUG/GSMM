use anyhow::{Context, Result};
use colored::*;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{broadcast, Mutex, RwLock};

use super::config::ServerConfig;
use super::java::detect_java_for_mc;
use super::metrics::{CpuSample, MetricsSample, ServerStats};

pub const LOCK_FILE_NAME: &str = "server.lock";
const HISTORY_CAP: usize = 180; // 180 campioni @ 2s = 6 minuti di storia
const SAMPLE_INTERVAL_SECS: u64 = 2;

/// Invia una notifica al webhook Discord configurato nel server (fire-and-forget).
/// Silenzioso in caso di assenza di URL o errore di rete: non blocca mai il server.
fn notify_discord(config: &ServerConfig, content: &str) {
    let config = config.clone();
    let content = content.to_string();
    tokio::spawn(async move {
        if let Err(e) = notify_discord_inner(&config, &content).await {
            eprintln!("⚠ Notifica Discord non inviata: {}", e);
        }
    });
}

/// Come `notify_discord`, ma attende l'invio: usata per le notifiche finali
/// (arresto/crash), altrimenti il task spawnato viene cancellato quando il
/// processo esce subito dopo e l'evento più importante va perso.
async fn notify_discord_await(config: &ServerConfig, content: &str) {
    if let Err(e) = notify_discord_inner(config, content).await {
        eprintln!("⚠ Notifica Discord non inviata: {}", e);
    }
}

async fn notify_discord_inner(config: &ServerConfig, content: &str) -> reqwest::Result<()> {
    let Some(url) = config
        .discord_webhook_url
        .as_deref()
        .map(str::trim)
        .filter(|u| !u.is_empty())
        .map(str::to_string)
    else {
        return Ok(());
    };
    let body = serde_json::json!({ "content": content, "username": "GSMM" });
    let client = crate::downloader::http_client();
    client
        .post(&url)
        .json(&body)
        .send()
        .await?
        .error_for_status()?;
    Ok(())
}

pub const MAX_AUTO_RESTARTS: u32 = 3;
const RESTART_DELAY_SECS: u64 = 5;
/// Uptime minimo perché il contatore di auto-restart si azzeri: i crash in
/// loop immediati (EULA, porta occupata, jar corrotto) non riavviano all'infinito.
const RESTART_RESET_UPTIME_SECS: u64 = 60;
/// Exit code della JVM quando riceve SIGTERM (128+15) o SIGINT (128+2):
/// sono arresti esterni volontari (es. `gsmm stop` via lock), NON crash.
const JVM_EXIT_SIGTERM: i32 = 143;
const JVM_EXIT_SIGINT: i32 = 130;

pub struct RunningServer {
    pub child: Child,
    pub stdin: Option<ChildStdin>,
    pub started_at: std::time::Instant,
    pub cpu_sample: Option<CpuSample>,
    pub dir: PathBuf,
}

#[derive(Clone)]
pub struct ServerManager {
    inner: Arc<Mutex<Option<RunningServer>>>,
    log_sender: broadcast::Sender<String>,
    history: Arc<RwLock<VecDeque<MetricsSample>>>,
    /// Exit code dell'ultimo processo terminato (None se ucciso da un segnale).
    last_exit: Arc<RwLock<Option<i32>>>,
    /// Serializza l'intera sequenza check→spawn→registrazione di `start()`,
    /// così due chiamate concorrenti non spawnano due JVM.
    start_mutex: Arc<Mutex<()>>,
}

impl ServerManager {
    pub fn new() -> Self {
        let (log_sender, _) = broadcast::channel(500);
        Self {
            inner: Arc::new(Mutex::new(None)),
            log_sender,
            history: Arc::new(RwLock::new(VecDeque::new())),
            last_exit: Arc::new(RwLock::new(None)),
            start_mutex: Arc::new(Mutex::new(())),
        }
    }

    pub async fn last_exit_code(&self) -> Option<i32> {
        *self.last_exit.read().await
    }

    /// Ritorna quando il processo gestito termina (polling su is_running).
    async fn wait_exit(&self) {
        loop {
            if !self.is_running().await {
                return;
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }

    pub fn subscribe_logs(&self) -> broadcast::Receiver<String> {
        self.log_sender.subscribe()
    }

    pub async fn is_running(&self) -> bool {
        let mut lock = self.inner.lock().await;
        if let Some(server) = lock.as_mut() {
            match server.child.try_wait() {
                Ok(Some(status)) => {
                    let dir = server.dir.clone();
                    *self.last_exit.write().await = status.code();
                    *lock = None;
                    drop(lock);
                    let _ = tokio::fs::remove_file(dir.join(LOCK_FILE_NAME)).await;
                    false
                }
                Ok(None) => true,
                Err(_) => {
                    let dir = server.dir.clone();
                    *lock = None;
                    drop(lock);
                    let _ = tokio::fs::remove_file(dir.join(LOCK_FILE_NAME)).await;
                    false
                }
            }
        } else {
            false
        }
    }

    /// Crea un lock file con il PID del processo GSMM per impedire doppii avvii
    /// sulla stessa directory (anche da processi diversi).
    ///
    /// La creazione è ATOMICA (`create_new`): due processi GSMM che partono
    /// insieme non possono entrambi vincere — chi arriva secondo trova il file
    /// già presente e valuta se è un lock valido o stantio.
    async fn acquire_lock(dir: &Path) -> Result<()> {
        let lock_path = dir.join(LOCK_FILE_NAME);
        for _ in 0..2 {
            let created = tokio::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&lock_path)
                .await;
            match created {
                Ok(_) => {
                    tokio::fs::write(
                        &lock_path,
                        format!("{} {}\n", std::process::id(), unix_now_secs()),
                    )
                    .await
                    .with_context(|| {
                        format!(
                            "Impossibile scrivere il lock file '{}'",
                            lock_path.display()
                        )
                    })?;
                    return Ok(());
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    let content = tokio::fs::read_to_string(&lock_path)
                        .await
                        .unwrap_or_default();
                    let pid = content
                        .split_whitespace()
                        .next()
                        .and_then(|s| s.parse::<u32>().ok());
                    let stale = match pid {
                        Some(p) => {
                            // Nostro PID (avvio precedente di questo stesso processo)
                            // oppure PID riciclato da un processo che non è Java.
                            p == std::process::id()
                                || !crate::core::metrics::process_alive(p)
                                || !crate::core::metrics::pid_is_java(p)
                        }
                        None => true, // lock illeggibile/corrotto
                    };
                    if stale {
                        let _ = tokio::fs::remove_file(&lock_path).await;
                        continue; // riprova la creazione atomica
                    }
                    anyhow::bail!(
                        "Rilevata un'altra istanza attiva per questo server (PID {}, lock: {}). Se è un residuo obsoleto, chiudila o elimina il file.",
                        pid.unwrap_or(0),
                        lock_path.display()
                    );
                }
                Err(e) => {
                    return Err(e).with_context(|| {
                        format!("Impossibile creare il lock file '{}'", lock_path.display())
                    });
                }
            }
        }
        anyhow::bail!(
            "Impossibile acquisire il lock (race ripetuta) in {}",
            dir.display()
        )
    }

    pub async fn start(&self, dir: &Path, config: &ServerConfig) -> Result<()> {
        // Serializza check→spawn→registrazione: due chiamate concorrenti
        // (es. doppio POST /api/start) non spawnano due JVM.
        let _start_guard = self.start_mutex.lock().await;

        if self.is_running().await {
            anyhow::bail!("Il server è già in esecuzione (gestito da questo processo GSMM)!");
        }

        let java = detect_java_for_mc(config.java_path.as_deref(), &config.mc_version)?;

        // Costruzione della riga di comando in base alla modalità di lancio
        let mut cmd = Command::new(&java.path);
        cmd.current_dir(dir);
        cmd.arg(format!("-Xms{}M", config.ram_min_mb));
        cmd.arg(format!("-Xmx{}M", config.ram_max_mb));
        for arg in &config.jvm_args {
            cmd.arg(arg);
        }

        let args_file = config.launch_args_file.as_ref().map(|rel| dir.join(rel));
        if let Some(args_path) = &args_file {
            if !args_path.exists() {
                anyhow::bail!(
                    "Il file @args del launcher '{}' non esiste più: riconfigura il server.",
                    args_path.display()
                );
            }
            // Launcher moderno (Forge/NeoForge): java @{args_file}.
            // Il CWD è la directory del server: bisogna passare il PERCORSO
            // relativo completo (es. @libraries/net/minecraftforge/.../unix_args.txt),
            // non solo il nome del file — altrimenti java non trova l'argfile.
            cmd.arg(format!(
                "@{}",
                config.launch_args_file.as_deref().unwrap_or_default()
            ));
            cmd.arg("nogui");
        } else {
            let jar_path = dir.join(&config.server_jar);
            if !jar_path.exists() {
                anyhow::bail!(
                    "Il file jar del server '{}' non esiste nella directory!",
                    jar_path.display()
                );
            }
            cmd.arg("-jar");
            cmd.arg(&config.server_jar);
            cmd.arg("nogui");
        }

        cmd.stdin(Stdio::piped());
        cmd.stdout(Stdio::piped());
        cmd.stderr(Stdio::piped());
        // Se il processo GSMM muore in modo anomalo, non lasciare orfani Java
        cmd.kill_on_drop(true);

        // Mantieni allineata la porta di server.properties con la config GSMM
        match ServerConfig::sync_port_in_properties(dir, config.port).await {
            Ok(true) => println!(
                "{}",
                format!("• server.properties allineata alla porta {}.", config.port).cyan()
            ),
            Ok(false) => {}
            Err(e) => println!(
                "{}",
                format!("⚠ Impossibile allineare server.properties: {}", e).yellow()
            ),
        }

        let full_cmd = format!("{:?}", cmd);
        println!(
            "{}",
            "═══════════════════════════════════════════════════════════".cyan()
        );
        println!("🚀 Avvio del server Minecraft in corso...");
        println!("🔧 Comando: {}", full_cmd.yellow());
        println!(
            "{}",
            "═══════════════════════════════════════════════════════════".cyan()
        );

        // Lock anti-doppio-avvio: dopo le validazioni, subito prima dello spawn
        Self::acquire_lock(dir).await?;

        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                let _ = tokio::fs::remove_file(dir.join(LOCK_FILE_NAME)).await;
                return Err(e).with_context(|| {
                    format!(
                        "Impossibile avviare il processo Java con '{}'",
                        java.path.display()
                    )
                });
            }
        };

        let stdout = child
            .stdout
            .take()
            .context("Impossibile catturare stdout")?;
        let stderr = child
            .stderr
            .take()
            .context("Impossibile catturare stderr")?;
        let stdin = child.stdin.take();

        let sender_out = self.log_sender.clone();
        tokio::spawn(async move {
            let mut reader = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = reader.next_line().await {
                let _ = sender_out.send(line);
            }
        });

        let sender_err = self.log_sender.clone();
        tokio::spawn(async move {
            let mut reader = BufReader::new(stderr).lines();
            while let Ok(Some(line)) = reader.next_line().await {
                let _ = sender_err.send(format!("[STDERR] {}", line));
            }
        });

        // Svuota la storia precedente del processo
        self.history.write().await.clear();
        // L'exit code del run precedente non deve essere letto come crash del nuovo
        *self.last_exit.write().await = None;

        let mut lock = self.inner.lock().await;
        // Aggiorna il lock file con il PID del processo Java: 'gsmm stop' lo usa
        // per inviare SIGTERM al server (shutdown hook JVM = salvataggio mondo)
        if let Some(java_pid) = child.id() {
            if let Err(e) = tokio::fs::write(
                dir.join(LOCK_FILE_NAME),
                format!("{} {}\n", java_pid, unix_now_secs()),
            )
            .await
            {
                // Non fatale (il server è già avviato), ma 'gsmm stop' cross-processo
                // non funzionerà finché il lock non sarà corretto.
                println!(
                    "{}",
                    format!("⚠ Impossibile aggiornare il lock con il PID Java: {}", e).yellow()
                );
            }
        }
        *lock = Some(RunningServer {
            child,
            stdin,
            started_at: std::time::Instant::now(),
            cpu_sample: None,
            dir: dir.to_path_buf(),
        });
        drop(lock);

        self.spawn_history_sampler();

        notify_discord(
            config,
            format!("🚀 **{}** — server avviato.", config.name).as_str(),
        );

        Ok(())
    }

    /// Task in background che campiona CPU/RAM ogni 2 secondi per la serie storica.
    fn spawn_history_sampler(&self) {
        let inner = self.inner.clone();
        let history = self.history.clone();

        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(SAMPLE_INTERVAL_SECS)).await;
                let still_running = {
                    let mut lock = inner.lock().await;
                    match lock.as_mut() {
                        Some(server) => matches!(server.child.try_wait(), Ok(None)),
                        None => false,
                    }
                };
                if !still_running {
                    break;
                }
                let mut lock = inner.lock().await;
                let _ = Self::stats_from_lock(&mut lock, None, Some(&history)).await;
            }
        });
    }

    /// Legge le statistiche correnti dallo stato interno, aggiornando opzionalmente la storia.
    async fn stats_from_lock(
        lock: &mut Option<RunningServer>,
        memory_limit_mb: Option<u32>,
        history: Option<&RwLock<VecDeque<MetricsSample>>>,
    ) -> ServerStats {
        if let Some(server) = lock.as_mut() {
            match server.child.try_wait() {
                Ok(None) => {
                    let pid = server.child.id();
                    let uptime_seconds = server.started_at.elapsed().as_secs();
                    let metrics = if let Some(p) = pid {
                        crate::core::metrics::read_process_metrics(p, &mut server.cpu_sample)
                    } else {
                        crate::core::metrics::ProcessMetrics::default()
                    };

                    let memory_percent = memory_limit_mb.and_then(|lim| {
                        if lim > 0 {
                            Some(
                                ((metrics.memory_rss_mb as f32 / lim as f32) * 100.0 * 10.0)
                                    .round()
                                    / 10.0,
                            )
                        } else {
                            None
                        }
                    });

                    let stats = ServerStats {
                        running: true,
                        pid,
                        cpu_percent: metrics.cpu_percent,
                        memory_mb: metrics.memory_rss_mb,
                        memory_limit_mb,
                        memory_percent,
                        uptime_seconds,
                    };

                    if let Some(h) = history {
                        let mut hist = h.write().await;
                        hist.push_back(MetricsSample {
                            ts: unix_now_secs(),
                            cpu_percent: stats.cpu_percent,
                            memory_mb: stats.memory_mb,
                        });
                        while hist.len() > HISTORY_CAP {
                            hist.pop_front();
                        }
                    }

                    stats
                }
                _ => {
                    let dir = server.dir.clone();
                    *lock = None;
                    let _ = tokio::fs::remove_file(dir.join(LOCK_FILE_NAME)).await;
                    ServerStats::offline(memory_limit_mb)
                }
            }
        } else {
            ServerStats::offline(memory_limit_mb)
        }
    }

    pub async fn get_stats(&self, memory_limit_mb: Option<u32>) -> ServerStats {
        let mut lock = self.inner.lock().await;
        Self::stats_from_lock(&mut lock, memory_limit_mb, None).await
    }

    pub async fn get_history(&self) -> Vec<MetricsSample> {
        self.history.read().await.iter().cloned().collect()
    }

    pub async fn send_command(&self, cmd_text: &str) -> Result<()> {
        let mut lock = self.inner.lock().await;
        if let Some(server) = lock.as_mut() {
            if let Some(stdin) = server.stdin.as_mut() {
                let formatted = format!("{}\n", cmd_text.trim());
                stdin
                    .write_all(formatted.as_bytes())
                    .await
                    .context("Impossibile inviare il comando allo stdin del server")?;
                stdin.flush().await.context("Flush stdin fallito")?;
                let _ = self.log_sender.send(format!("> {}", cmd_text.trim()));
                return Ok(());
            }
        }
        anyhow::bail!("Il server non è in esecuzione!");
    }

    /// Arresto graceful: invia 'stop' e ATTENDE l'uscita (max 15s, poi kill).
    pub async fn stop(&self) -> Result<()> {
        if !self.is_running().await {
            anyhow::bail!("Il server non è in esecuzione!");
        }

        let _ = self.send_command("stop").await;

        for _ in 0..30 {
            tokio::time::sleep(Duration::from_millis(500)).await;
            if !self.is_running().await {
                return Ok(());
            }
        }

        // Ancora vivo dopo 15s: kill forzata
        let mut lock = self.inner.lock().await;
        if let Some(server) = lock.as_mut() {
            let dir = server.dir.clone();
            let _ = server.child.kill().await;
            let _ = tokio::fs::remove_file(dir.join(LOCK_FILE_NAME)).await;
        }
        *lock = None;

        Ok(())
    }

    /// Console attaccata interattiva (gsmm start).
    pub async fn run_attached_cli(&self, dir: &Path, config: &ServerConfig) -> Result<()> {
        self.start(dir, config).await?;
        println!(
            "{}",
            "═══════════════════════════════════════════════════════════".cyan()
        );
        println!(
            "{}",
            format!("✓ Server '{}' avviato con successo!", config.name)
                .green()
                .bold()
        );
        println!(
            "{}",
            "• Comandi Minecraft:  Digita direttamente 'list', 'op <nome>', 'stop' ecc.".white()
        );
        println!("{}", "• Comandi GSMM:       Usa '!check', '!mod add <nome>', '!status', '!help' o 'gsmm ...'.".cyan());
        println!(
            "{}",
            "• Arresto:            Scrivi 'stop', Ctrl+C o Ctrl+D (shutdown graceful con salvataggio mondo).".yellow()
        );
        println!(
            "{}",
            "═══════════════════════════════════════════════════════════\n".cyan()
        );

        let mut log_rx = self.subscribe_logs();
        let manager_cmd = self.clone();

        // Task che stampa i log sul terminale
        tokio::spawn(async move {
            while let Ok(line) = log_rx.recv().await {
                if line.starts_with("> ") || line.contains("WARN") {
                    println!("{}", line.yellow());
                } else if line.contains("ERROR") || line.contains("[STDERR]") {
                    println!("{}", line.red());
                } else {
                    println!("{}", line);
                }
            }
        });

        // Loop principale: stdin dell'utente, segnali (Ctrl+C) o morte del server.
        // Senza questo select, Ctrl+C/EOF/SIGHUP ucciderebbero GSMM lasciando la
        // JVM orfana (o il mondo non salvato).
        let mut stdin_reader = BufReader::new(tokio::io::stdin()).lines();
        loop {
            tokio::select! {
                line = stdin_reader.next_line() => {
                    match line {
                        Ok(Some(line)) => {
                            let trimmed = line.trim();
                            if trimmed.is_empty() {
                                continue;
                            }
                            if !manager_cmd.is_running().await {
                                println!("{}", "Il server si è arrestato.".red());
                                break;
                            }

                            // Comandi GSMM locali (!check, !mod add, ...)
                            match crate::cli::handle_console_input(trimmed, dir, Some(self)).await {
                                Ok(true) => continue,
                                Err(e) => {
                                    eprintln!("Errore comando GSMM: {}", e);
                                    continue;
                                }
                                Ok(false) => {}
                            }

                            if trimmed == "stop" {
                                println!("{}", "Arresto del server in corso...".yellow());
                                if let Err(e) = manager_cmd.stop().await {
                                    eprintln!("Errore durante l'arresto: {}", e);
                                } else {
                                    println!("{}", "✓ Server arrestato correttamente.".green());
                                }
                                break;
                            }

                            if let Err(e) = manager_cmd.send_command(trimmed).await {
                                eprintln!("Errore nell'invio del comando: {}", e);
                            }
                        }
                        Ok(None) => {
                            // EOF (Ctrl+D): arresto graceful, non lasciare la JVM orfana.
                            println!("{}", "Input terminato: arresto graceful del server...".yellow());
                            let _ = self.stop().await;
                            break;
                        }
                        Err(e) => {
                            eprintln!("Errore lettura stdin: {}", e);
                            break;
                        }
                    }
                }
                _ = shutdown_signal() => {
                    println!("{}", "Ctrl+C ricevuto: arresto graceful del server (salvataggio mondo)...".yellow());
                    let _ = self.stop().await;
                    println!("{}", "✓ Uscita.".green());
                    break;
                }
                _ = self.wait_exit() => {
                    // Il processo Minecraft è morto da solo: riportiamolo all'utente.
                    println!("{}", "Il server Minecraft si è arrestato.".yellow());
                    break;
                }
            }
        }

        Ok(())
    }

    /// Modalità supervisore senza console (gsmm start --daemon): pensata per systemd/Task Scheduler.
    /// Resta in primo piano, inoltra i log su stdout (→ journald) e gestisce SIGTERM/SIGINT
    /// con arresto graceful del server Minecraft.
    pub async fn run_supervisor(&self, dir: &Path, config: &ServerConfig) -> Result<()> {
        self.start(dir, config).await?;
        println!(
            "{}",
            format!(
                "✓ Server '{}' avviato in modalità supervisore (daemon).",
                config.name
            )
            .green()
            .bold()
        );
        println!(
            "{}",
            "• Log inoltrati su stdout. SIGTERM/SIGINT = arresto graceful.".cyan()
        );
        if config.auto_restart {
            println!(
                "{}",
                format!(
                    "• Auto-restart attivo: max {} tentativi, {}s di distanza.",
                    MAX_AUTO_RESTARTS, RESTART_DELAY_SECS
                )
                .cyan()
            );
        }

        let mut log_rx = self.subscribe_logs();
        tokio::spawn(async move {
            while let Ok(line) = log_rx.recv().await {
                println!("{}", line);
            }
        });

        // Contatore di riavvii consecutivi: si azzera solo quando il server resta
        // in piedi più di RESTART_RESET_UPTIME_SECS. Un crash immediato in loop
        // (EULA, porta occupata, jar corrotto) esaurisce quindi i tentativi invece
        // di riavviare all'infinito.
        let mut restart_count: u32 = 0;
        let mut run_started = std::time::Instant::now();

        loop {
            tokio::select! {
                _ = shutdown_signal() => {
                    println!("{}", "Segnale di arresto ricevuto: shutdown graceful del server...".yellow());
                    let _ = self.stop().await;
                    notify_discord_await(config, format!("🛑 **{}** — server arrestato (GSMM spento).", config.name).as_str()).await;
                    println!("{}", "✓ Server arrestato correttamente.".green());
                    return Ok(());
                }
                _ = self.wait_exit() => {
                    let code = self.last_exit_code().await;
                    let uptime_secs = run_started.elapsed().as_secs();
                    if uptime_secs > RESTART_RESET_UPTIME_SECS {
                        restart_count = 0;
                    }

                    // Exit 0 / None (kill) / 143 / 130 = arresto volontario o esterno
                    // (comando `stop`, SIGTERM di systemd, `gsmm stop` via lock):
                    // NON è un crash, nessun riavvio automatico.
                    if matches!(
                        code,
                        None | Some(0) | Some(JVM_EXIT_SIGTERM) | Some(JVM_EXIT_SIGINT)
                    ) {
                        println!(
                            "{}",
                            format!(
                                "Il server Minecraft si è arrestato correttamente (exit code: {}).",
                                code.map(|c| c.to_string()).unwrap_or_else(|| "segnale".into())
                            )
                            .yellow()
                        );
                        notify_discord_await(config, format!("🛑 **{}** — server arrestato.", config.name).as_str()).await;
                        return Ok(());
                    }

                    if !config.auto_restart {
                        notify_discord_await(config, format!("⚠️ **{}** — server terminato in modo anomalo (exit code: {:?}).", config.name, code).as_str()).await;
                        anyhow::bail!("Il server è terminato in modo anomalo (exit code: {:?}).", code);
                    }

                    if restart_count >= MAX_AUTO_RESTARTS {
                        println!(
                            "{}",
                            format!(
                                "✗ Crash loop rilevato ({} riavvii consecutivi, uptime ultimo run: {}s): auto-restart disattivato.",
                                MAX_AUTO_RESTARTS, uptime_secs
                            )
                            .red()
                            .bold()
                        );
                        notify_discord_await(config, format!("❌ **{}** — crash loop: auto-restart disattivato dopo {} riavvii consecutivi.", config.name, MAX_AUTO_RESTARTS).as_str()).await;
                        anyhow::bail!(
                            "Crash loop rilevato: auto-restart disattivato dopo {} riavvii consecutivi.",
                            MAX_AUTO_RESTARTS
                        );
                    }

                    restart_count += 1;
                    println!(
                        "{}",
                        format!(
                            "⚠ Crash del server rilevato (exit code: {:?}). Riavvio automatico tra {}s (tentativo {}/{}).",
                            code, RESTART_DELAY_SECS, restart_count, MAX_AUTO_RESTARTS
                        )
                        .yellow()
                        .bold()
                    );
                    notify_discord(
                        config,
                        format!(
                            "⚠️ **{}** — crash rilevato (exit code: {:?}), riavvio automatico (tentativo {}/{}).",
                            config.name, code, restart_count, MAX_AUTO_RESTARTS
                        )
                        .as_str(),
                    );
                    tokio::select! {
                        _ = tokio::time::sleep(Duration::from_secs(RESTART_DELAY_SECS)) => {}
                        _ = shutdown_signal() => {
                            println!("{}", "Segnale di arresto ricevuto durante il riavvio: shutdown graceful...".yellow());
                            let _ = self.stop().await;
                            notify_discord_await(config, format!("🛑 **{}** — server arrestato (GSMM spento).", config.name).as_str()).await;
                            return Ok(());
                        }
                    }
                    match self.start(dir, config).await {
                        Ok(()) => {
                            println!("{}", "✓ Server riavviato dopo il crash.".green().bold());
                            run_started = std::time::Instant::now();
                            // Si torna ad attendere la fine del nuovo processo
                        }
                        Err(e) => {
                            println!("{}", format!("✗ Riavvio fallito: {}", e).red());
                            notify_discord_await(config, format!("❌ **{}** — riavvio automatico fallito: {}.", config.name, e).as_str()).await;
                            anyhow::bail!("Riavvio automatico fallito: {}.", e);
                        }
                    }
                }
            }
        }
    }
}

/// Attende SIGTERM o SIGINT (ctrl+c).
async fn shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let mut term =
            signal(SignalKind::terminate()).expect("Impossibile installare handler SIGTERM");
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {},
            _ = term.recv() => {},
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

fn unix_now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
