use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use tokio::fs;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum LoaderType {
    Vanilla,
    Paper,
    Purpur,
    Fabric,
    NeoForge,
    Forge,
}

impl std::fmt::Display for LoaderType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LoaderType::Vanilla => write!(f, "Vanilla"),
            LoaderType::Paper => write!(f, "Paper"),
            LoaderType::Purpur => write!(f, "Purpur"),
            LoaderType::Fabric => write!(f, "Fabric"),
            LoaderType::NeoForge => write!(f, "NeoForge"),
            LoaderType::Forge => write!(f, "Forge"),
        }
    }
}

impl LoaderType {
    /// Cartella in cui vanno mod/plugin: `mods/` per i modloader, `plugins/`
    /// per Paper/Purpur, nessuna per Vanilla.
    pub fn content_dir(&self) -> Option<&'static str> {
        match self {
            LoaderType::Fabric | LoaderType::Forge | LoaderType::NeoForge => Some("mods"),
            LoaderType::Paper | LoaderType::Purpur => Some("plugins"),
            LoaderType::Vanilla => None,
        }
    }

    /// Tipo di progetto Modrinth installabile ("mod" o "plugin").
    pub fn modrinth_project_type(&self) -> &'static str {
        match self {
            LoaderType::Paper | LoaderType::Purpur => "plugin",
            _ => "mod",
        }
    }

    /// Loader Modrinth compatibili, in ordine di preferenza. Paper esegue
    /// anche i plugin Spigot/Bukkit, Purpur anche quelli Paper.
    pub fn modrinth_loaders(&self) -> Vec<&'static str> {
        match self {
            LoaderType::Vanilla => vec![],
            LoaderType::Paper => vec!["paper", "spigot", "bukkit"],
            LoaderType::Purpur => vec!["purpur", "paper", "spigot", "bukkit"],
            LoaderType::Fabric => vec!["fabric"],
            LoaderType::Forge => vec!["forge"],
            LoaderType::NeoForge => vec!["neoforge"],
        }
    }
}

impl std::str::FromStr for LoaderType {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_lowercase().as_str() {
            "vanilla" => Ok(LoaderType::Vanilla),
            "paper" => Ok(LoaderType::Paper),
            "purpur" => Ok(LoaderType::Purpur),
            "fabric" => Ok(LoaderType::Fabric),
            "neoforge" | "neo" => Ok(LoaderType::NeoForge),
            "forge" => Ok(LoaderType::Forge),
            other => anyhow::bail!("Loader sconosciuto: '{}' (validi: vanilla, paper, purpur, fabric, neoforge, forge)", other),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerConfig {
    pub name: String,
    pub mc_version: String,
    pub loader: LoaderType,
    pub loader_version: Option<String>,
    pub server_jar: String,
    pub java_path: Option<String>,
    pub ram_min_mb: u32,
    pub ram_max_mb: u32,
    pub port: u16,
    pub jvm_args: Vec<String>,
    /// File @args per i launcher moderni Forge/NeoForge (relativo alla dir server).
    /// Quando è impostato, java viene invocato con `@{args_file}` invece di `-jar {server_jar}`.
    #[serde(default)]
    pub launch_args_file: Option<String>,
    /// Riavvia automaticamente il server se il processo Java esce in modo anomalo.
    /// Usato solo da `start --daemon`; un arresto pulito (exit code 0) non riavvia.
    #[serde(default)]
    pub auto_restart: bool,
    /// URL webhook Discord per notifiche di avvio/arresto/crash (opzionale).
    #[serde(default)]
    pub discord_webhook_url: Option<String>,
    /// Secondi concessi al server per salvare e uscire dopo `stop` prima di
    /// passare a SIGTERM e infine al kill. I mondi grandi possono superare i 60 s.
    #[serde(default = "default_stop_timeout")]
    pub stop_timeout_secs: u64,
}

pub const DEFAULT_STOP_TIMEOUT_SECS: u64 = 90;

/// Normalizza la RAM richiesta: minimo 512 MB e Xms sempre <= Xmx (con
/// `max(1024, r/2)` per r < 1024 la JVM non partiva: "Initial heap size
/// larger than maximum").
pub fn normalize_ram(max_mb: u32) -> (u32, u32) {
    let max = max_mb.max(512);
    let min = ((max / 2).max(1024)).min(max);
    (min, max)
}

fn default_stop_timeout() -> u64 {
    DEFAULT_STOP_TIMEOUT_SECS
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            name: "Minecraft Server".to_string(),
            mc_version: crate::core::mcversion::FALLBACK_MC_VERSION.to_string(),
            loader: LoaderType::Fabric,
            loader_version: None,
            server_jar: "server.jar".to_string(),
            java_path: None,
            ram_min_mb: 2048,
            ram_max_mb: 4096,
            port: 25565,
            jvm_args: vec![
                "-XX:+UseG1GC".to_string(),
                "-XX:+ParallelRefProcEnabled".to_string(),
                "-XX:MaxGCPauseMillis=200".to_string(),
                "-XX:+UnlockExperimentalVMOptions".to_string(),
                "-XX:+DisableExplicitGC".to_string(),
                "-XX:+AlwaysPreTouch".to_string(),
            ],
            launch_args_file: None,
            auto_restart: false,
            discord_webhook_url: None,
            stop_timeout_secs: DEFAULT_STOP_TIMEOUT_SECS,
        }
    }
}

pub const CONFIG_FILE_NAME: &str = ".gsmm.json";

/// Legge server.properties come mappa chiave → valore (commenti esclusi).
pub fn read_properties(dir: &Path) -> Result<std::collections::HashMap<String, String>> {
    let path = dir.join("server.properties");
    let content = std::fs::read_to_string(&path)
        .with_context(|| format!("Impossibile leggere '{}'", path.display()))?;
    Ok(content
        .lines()
        .map(str::trim_start)
        .filter(|l| !l.is_empty() && !l.starts_with('#') && !l.starts_with('!'))
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.trim().to_string(), v.to_string()))
        .collect())
}

/// Nome della cartella del mondo principale (`level-name`, default "world").
pub fn level_name(dir: &Path) -> String {
    read_properties(dir)
        .ok()
        .and_then(|p| p.get("level-name").cloned())
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "world".to_string())
}

/// Porta RCON suggerita: porta di gioco + 10 (25565 → 25575, il default di
/// Minecraft). Server diversi sulla stessa macchina non collidono.
pub fn rcon_port_for(game_port: u16) -> u16 {
    game_port.checked_add(10).unwrap_or(25575)
}

/// Aggiorna o aggiunge chiavi in server.properties lasciando intatto il resto.
/// Restituisce true se il file è cambiato.
pub async fn set_properties(dir: &Path, updates: &[(&str, String)]) -> Result<bool> {
    let prop_path = dir.join("server.properties");
    let content = if prop_path.exists() {
        fs::read_to_string(&prop_path)
            .await
            .with_context(|| format!("Impossibile leggere '{}'", prop_path.display()))?
    } else {
        String::new()
    };
    let mut seen = vec![false; updates.len()];
    let mut changed = false;
    let mut out_lines: Vec<String> = Vec::new();
    for line in content.lines() {
        let trimmed = line.trim_start();
        let key = trimmed.split_once('=').map(|(k, _)| k.trim());
        match key.and_then(|k| updates.iter().position(|(uk, _)| *uk == k)) {
            Some(i) => {
                let new_line = format!("{}={}", updates[i].0, updates[i].1);
                if trimmed != new_line {
                    changed = true;
                }
                out_lines.push(new_line);
                seen[i] = true;
            }
            None => out_lines.push(line.to_string()),
        }
    }
    for (i, (k, v)) in updates.iter().enumerate() {
        if !seen[i] {
            out_lines.push(format!("{}={}", k, v));
            changed = true;
        }
    }
    if changed {
        let mut new_content = out_lines.join("\n");
        new_content.push('\n');
        atomic_write(&prop_path, &new_content).await?;
    }
    Ok(changed)
}

/// Scrittura atomica: scrive su un file temporaneo e poi rinomina.
/// Un crash a metà scrittura non corrompe il file di destinazione.
pub async fn atomic_write(path: &Path, content: &str) -> Result<()> {
    let tmp = path.with_extension(format!("tmp-{}", uuid::Uuid::new_v4().simple()));
    fs::write(&tmp, content).await.with_context(|| {
        format!(
            "Impossibile scrivere il file temporaneo '{}'",
            tmp.display()
        )
    })?;
    fs::rename(&tmp, path)
        .await
        .with_context(|| format!("Impossibile finalizzare '{}'", path.display()))?;
    Ok(())
}

impl ServerConfig {
    pub async fn load_from_dir(dir: &Path) -> Result<Self> {
        let config_path = dir.join(CONFIG_FILE_NAME);
        if !config_path.exists() {
            anyhow::bail!(
                "Nessuna configurazione GSMM trovata in '{}'. Esegui prima 'gsmm init'!",
                dir.display()
            );
        }
        let content = fs::read_to_string(&config_path)
            .await
            .with_context(|| format!("Impossibile leggere '{}'", config_path.display()))?;
        let config: ServerConfig = serde_json::from_str(&content)
            .with_context(|| format!("Errore nel parsing di '{}'", config_path.display()))?;
        Ok(config)
    }

    pub async fn save_to_dir(&self, dir: &Path) -> Result<PathBuf> {
        let config_path = dir.join(CONFIG_FILE_NAME);
        let content = serde_json::to_string_pretty(self)?;
        atomic_write(&config_path, &content).await?;
        Ok(config_path)
    }

    pub async fn ensure_eula(dir: &Path) -> Result<()> {
        let eula_path = dir.join("eula.txt");
        if eula_path.exists() {
            return Ok(());
        }
        let content = "# By changing the setting below to TRUE you are indicating your agreement to the Mojang EULA (https://account.mojang.com/documents/minecraft_eula).\neula=true\n";
        fs::write(&eula_path, content)
            .await
            .with_context(|| format!("Impossibile creare '{}'", eula_path.display()))?;
        Ok(())
    }

    pub async fn ensure_server_properties(dir: &Path, port: u16, motd: &str) -> Result<()> {
        let prop_path = dir.join("server.properties");
        if !prop_path.exists() {
            // RCON attivo con password casuale: permette a GSMM di arrestare e
            // salvare il server anche da un altro processo (e su Windows, dove
            // non esiste SIGTERM). La porta RCON NON va aperta sul router.
            let rcon_port = rcon_port_for(port);
            let rcon_pw = crate::core::rcon::random_password();
            let content = format!(
                "server-port={port}\nquery.port={port}\nmotd={motd}\nonline-mode=true\nenable-rcon=true\nrcon.port={rcon_port}\nrcon.password={rcon_pw}\nbroadcast-rcon-to-ops=false\nmax-players=20\nview-distance=10\nsimulation-distance=8\nsync-chunk-writes=true\n"
            );
            fs::write(&prop_path, content)
                .await
                .with_context(|| format!("Impossibile creare '{}'", prop_path.display()))?;
        } else {
            Self::sync_port_in_properties(dir, port).await?;
        }
        Ok(())
    }

    /// Aggiorna (senza riscrivere tutto il file) le righe server-port e query.port
    /// affinché corrispondano alla porta nella config GSMM.
    pub async fn sync_port_in_properties(dir: &Path, port: u16) -> Result<bool> {
        let prop_path = dir.join("server.properties");
        if !prop_path.exists() {
            return Ok(false);
        }
        let content = fs::read_to_string(&prop_path)
            .await
            .with_context(|| format!("Impossibile leggere '{}'", prop_path.display()))?;
        let mut changed = false;
        let mut out_lines: Vec<String> = Vec::new();
        let mut seen_port = false;
        let mut seen_query = false;
        let old_port: Option<u16> = content.lines().find_map(|l| {
            l.trim_start()
                .strip_prefix("server-port=")
                .and_then(|v| v.trim().parse().ok())
        });

        for line in content.lines() {
            let trimmed = line.trim_start();
            if trimmed.starts_with("server-port=") {
                if trimmed != format!("server-port={port}") {
                    changed = true;
                }
                out_lines.push(format!("server-port={port}"));
                seen_port = true;
            } else if trimmed.starts_with("query.port=") {
                if trimmed != format!("query.port={port}") {
                    changed = true;
                }
                out_lines.push(format!("query.port={port}"));
                seen_query = true;
            } else if let (Some(old), Some(v)) = (old_port, trimmed.strip_prefix("rcon.port=")) {
                // Se rcon.port segue la convenzione GSMM (porta di gioco + 10),
                // lo spostiamo insieme alla porta di gioco.
                if old != port && v.trim().parse::<u32>().ok() == Some(old as u32 + 10) {
                    out_lines.push(format!("rcon.port={}", rcon_port_for(port)));
                    changed = true;
                } else {
                    out_lines.push(line.to_string());
                }
            } else {
                out_lines.push(line.to_string());
            }
        }
        if !seen_port {
            out_lines.push(format!("server-port={port}"));
            changed = true;
        }
        if !seen_query {
            out_lines.push(format!("query.port={port}"));
            changed = true;
        }

        if changed {
            let mut new_content = out_lines.join("\n");
            if !new_content.ends_with('\n') {
                new_content.push('\n');
            }
            atomic_write(&prop_path, &new_content).await?;
        }
        Ok(changed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn sync_port_moves_gsmm_rcon_port() {
        let dir = std::env::temp_dir().join(format!("gsmm-sync-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("server.properties");
        std::fs::write(&p, "server-port=25565\nquery.port=25565\nrcon.port=25575\n").unwrap();
        assert!(ServerConfig::sync_port_in_properties(&dir, 25600)
            .await
            .unwrap());
        let s = std::fs::read_to_string(&p).unwrap();
        assert!(s.contains("server-port=25600"));
        assert!(s.contains("rcon.port=25610"));

        // rcon.port personalizzato: non va toccato
        std::fs::write(&p, "server-port=25565\nquery.port=25565\nrcon.port=30000\n").unwrap();
        ServerConfig::sync_port_in_properties(&dir, 25600)
            .await
            .unwrap();
        assert!(std::fs::read_to_string(&p)
            .unwrap()
            .contains("rcon.port=30000"));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn loader_type_parse() {
        assert_eq!("fabric".parse::<LoaderType>().unwrap(), LoaderType::Fabric);
        assert_eq!("PAPER".parse::<LoaderType>().unwrap(), LoaderType::Paper);
        assert_eq!("neo".parse::<LoaderType>().unwrap(), LoaderType::NeoForge);
        assert_eq!("forge".parse::<LoaderType>().unwrap(), LoaderType::Forge);
        assert!("paperp".parse::<LoaderType>().is_err());
    }

    #[test]
    fn config_backward_compat_new_fields_default() {
        // Config scritta da versioni precedenti: i campi nuovi devono avere default sensati
        let json = r#"{"name":"v","mc_version":"1.21.1","loader":"Paper","server_jar":"paper.jar","ram_min_mb":1024,"ram_max_mb":2048,"port":25565,"jvm_args":[]}"#;
        let cfg: ServerConfig = serde_json::from_str(json).unwrap();
        assert!(!cfg.auto_restart);
        assert!(cfg.launch_args_file.is_none());
        assert!(cfg.discord_webhook_url.is_none());
        assert_eq!(cfg.stop_timeout_secs, DEFAULT_STOP_TIMEOUT_SECS);
    }

    #[test]
    fn properties_helpers() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let dir = std::env::temp_dir().join(format!("gsmm-test-p-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(
                dir.join("server.properties"),
                "#commento\nlevel-name=survival\nenable-rcon=false\n",
            )
            .unwrap();
            assert_eq!(level_name(&dir), "survival");
            let changed = set_properties(
                &dir,
                &[
                    ("enable-rcon", "true".into()),
                    ("rcon.port", "25575".into()),
                ],
            )
            .await
            .unwrap();
            assert!(changed);
            let p = read_properties(&dir).unwrap();
            assert_eq!(p.get("enable-rcon").map(String::as_str), Some("true"));
            assert_eq!(p.get("rcon.port").map(String::as_str), Some("25575"));
            assert_eq!(p.get("level-name").map(String::as_str), Some("survival"));
            assert_eq!(rcon_port_for(25566), 25576);
            std::fs::remove_dir_all(&dir).ok();
        });
    }

    #[test]
    fn new_server_properties_enable_rcon() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let dir = std::env::temp_dir().join(format!("gsmm-test-np-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&dir).unwrap();
            ServerConfig::ensure_server_properties(&dir, 25565, "x")
                .await
                .unwrap();
            let s = crate::core::rcon::RconSettings::from_server_dir(&dir).unwrap();
            assert_eq!(s.port, 25575);
            assert_eq!(s.password.len(), 32);
            std::fs::remove_dir_all(&dir).ok();
        });
    }

    #[test]
    fn config_roundtrip() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let dir = std::env::temp_dir().join(format!("gsmm-test-cfg-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&dir).unwrap();
            let config = ServerConfig {
                name: "test".into(),
                mc_version: "1.21.1".into(),
                loader: LoaderType::Fabric,
                loader_version: None,
                server_jar: "server.jar".into(),
                java_path: None,
                ram_min_mb: 2048,
                ram_max_mb: 4096,
                port: 25565,
                jvm_args: vec!["-XX:+UseG1GC".into()],
                launch_args_file: Some("libraries/x/unix_args.txt".into()),
                auto_restart: true,
                discord_webhook_url: Some("https://discord.com/api/webhooks/x/y".into()),
                stop_timeout_secs: 120,
            };
            config.save_to_dir(&dir).await.unwrap();
            let loaded = ServerConfig::load_from_dir(&dir).await.unwrap();
            assert_eq!(
                loaded.launch_args_file,
                Some("libraries/x/unix_args.txt".into())
            );
            std::fs::remove_dir_all(&dir).ok();
        });
    }

    #[test]
    fn old_config_without_launch_args_file_loads() {
        // Config v0.1: senza campo launch_args_file → serde default None
        let json = r#"{"name":"s","mc_version":"1.20.1","loader":"Paper","loader_version":null,"server_jar":"server.jar","java_path":null,"ram_min_mb":2048,"ram_max_mb":4096,"port":25565,"jvm_args":[]}"#;
        let cfg: ServerConfig = serde_json::from_str(json).unwrap();
        assert_eq!(cfg.launch_args_file, None);
        assert_eq!(cfg.loader, LoaderType::Paper);
    }

    #[test]
    fn sync_port_updates_only_port_lines() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let dir =
                std::env::temp_dir().join(format!("gsmm-test-props-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&dir).unwrap();
            let path = dir.join("server.properties");
            std::fs::write(
                &path,
                "motd=Ciao\nserver-port=25565\nview-distance=10\nquery.port=25565\n",
            )
            .unwrap();

            let changed = ServerConfig::sync_port_in_properties(&dir, 25566)
                .await
                .unwrap();
            assert!(changed);
            let content = std::fs::read_to_string(&path).unwrap();
            assert!(content.contains("server-port=25566"));
            assert!(content.contains("query.port=25566"));
            assert!(content.contains("motd=Ciao"));
            assert!(content.contains("view-distance=10"));

            // Seconda chiamata: nessuna modifica
            let changed_again = ServerConfig::sync_port_in_properties(&dir, 25566)
                .await
                .unwrap();
            assert!(!changed_again);
            std::fs::remove_dir_all(&dir).ok();
        });
    }

    #[test]
    fn atomic_write_works() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let dir =
                std::env::temp_dir().join(format!("gsmm-test-atomic-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&dir).unwrap();
            let path = dir.join("f.txt");
            atomic_write(&path, "hello").await.unwrap();
            assert_eq!(std::fs::read_to_string(&path).unwrap(), "hello");
            // Nessun tmp rimasto
            let leftovers: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().collect();
            assert_eq!(leftovers.len(), 1);
            std::fs::remove_dir_all(&dir).ok();
        });
    }
}
