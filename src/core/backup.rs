use anyhow::{Context, Result};
use colored::Colorize;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use flate2::Compression;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use tar::{Archive, Builder};

use crate::core::config::CONFIG_FILE_NAME;
use crate::core::process::ServerManager;

pub const BACKUPS_DIR_NAME: &str = "backups";
/// Quanti backup mantenere per server (i più vecchi vengono eliminati).
pub const DEFAULT_KEEP: usize = 10;

/// Mutua esclusione backup↔restore: creare un backup durante un ripristino
/// (o due ripristini concorrenti dalla Web UI) corromperebbe il mondo.
static BACKUP_RESTORE_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Crea un backup del mondo + configurazioni. Se il server è gestito da questo
/// processo GSMM, esegue `save-off` + `save-all flush` prima dell'archiviazione
/// e `save-on` SEMPRE dopo (anche in caso di errore), per evitare mondi
/// inconsistenti o un autosave disattivato per sempre.
pub async fn create_world_backup(
    server_dir: &Path,
    manager: Option<&ServerManager>,
    keep: usize,
) -> Result<PathBuf> {
    let _guard = BACKUP_RESTORE_LOCK.lock().await;

    let save = prepare_consistent_save(server_dir, manager).await;
    // La compressione tar.gz è CPU/IO bound: eseguita fuori dal runtime async
    let dir = server_dir.to_path_buf();
    let result = tokio::task::spawn_blocking(move || create_world_backup_blocking(&dir))
        .await
        .with_context(|| "Task di backup terminato in modo anomalo");

    // Riattiva l'autosave anche se il backup è fallito
    match save {
        SaveMode::Local => {
            if let Some(mgr) = manager {
                let _ = mgr.send_command("save-on").await;
            }
        }
        SaveMode::Rcon => {
            let _ = crate::core::rcon::exec(server_dir, "save-on").await;
        }
        SaveMode::None => {}
    }

    let (backup_path, backups_dir) = result??;

    prune_old_backups(&backups_dir, keep)?;

    Ok(backup_path)
}

/// Come è stato messo in pausa l'autosave (per riattivarlo dopo).
enum SaveMode {
    /// Server gestito da questo processo: comandi su stdin.
    Local,
    /// Server gestito da un altro processo GSMM: comandi via RCON.
    Rcon,
    /// Server fermo, oppure in esecuzione senza modo di comandarlo.
    None,
}

/// Timeout di attesa del salvataggio ("Saved the game").
const SAVE_WAIT_SECS: u64 = 60;

/// `save-off` + `save-all flush` e attesa che il salvataggio sia finito,
/// così l'archivio non contiene region file scritti a metà.
async fn prepare_consistent_save(server_dir: &Path, manager: Option<&ServerManager>) -> SaveMode {
    if let Some(mgr) = manager {
        if mgr.is_running().await {
            println!(
                "{}",
                "• Server attivo: save-off + save-all flush per un backup consistente...".cyan()
            );
            // Iscrizione ai log PRIMA del comando, per non perdere la conferma
            let mut rx = mgr.subscribe_logs();
            let _ = mgr.send_command("save-off").await;
            let _ = mgr.send_command("save-all flush").await;
            let waited =
                tokio::time::timeout(std::time::Duration::from_secs(SAVE_WAIT_SECS), async {
                    loop {
                        match rx.recv().await {
                            Ok(line) if line.contains("Saved the game") => break,
                            Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                            Err(_) => break,
                        }
                    }
                })
                .await;
            if waited.is_err() {
                println!(
                    "{}",
                    "⚠ Conferma del salvataggio non ricevuta entro 60s: procedo comunque.".yellow()
                );
            }
            return SaveMode::Local;
        }
    }

    if crate::core::process::running_java_pid(server_dir).is_some() {
        if crate::core::rcon::RconSettings::from_server_dir(server_dir).is_some() {
            println!(
                "{}",
                "• Server attivo in un altro processo: save-off + save-all flush via RCON..."
                    .cyan()
            );
            // Via RCON il comando risponde solo a salvataggio completato
            let off = crate::core::rcon::exec(server_dir, "save-off").await;
            let flush = crate::core::rcon::exec(server_dir, "save-all flush").await;
            if off.is_ok() && flush.is_ok() {
                return SaveMode::Rcon;
            }
            println!(
                "{}",
                "⚠ RCON non risponde: il backup potrebbe non essere consistente.".yellow()
            );
        } else {
            println!(
                "{}",
                "⚠ Il server è acceso in un altro processo e RCON non è attivo: il backup potrebbe contenere dati non salvati. Usa 'gsmm rcon enable' o fai il backup dalla console del server.".yellow()
            );
        }
    }
    SaveMode::None
}

/// Cartelle e file da includere nel backup.
fn backup_entries(server_dir: &Path) -> (Vec<String>, Vec<&'static str>) {
    let level = crate::core::config::level_name(server_dir);
    let mut dirs = vec![
        level.clone(),
        // Bukkit/Paper fino a 1.21.x: dimensioni in cartelle separate
        // (da Paper 26.1 stanno in <level>/dimensions/).
        format!("{}_nether", level),
        format!("{}_the_end", level),
        // Configurazioni di plugin e mod (i jar delle mod si riscaricano)
        "plugins".to_string(),
        "config".to_string(),
    ];
    dirs.dedup();
    let files = vec![
        "server.properties",
        CONFIG_FILE_NAME,
        "whitelist.json",
        "ops.json",
        "banned-players.json",
        "banned-ips.json",
        "bukkit.yml",
        "spigot.yml",
        "paper-global.yml",
    ];
    (dirs, files)
}

/// File da NON archiviare: il lock della sessione (bloccato dalla JVM su
/// Windows: leggerlo farebbe fallire il backup) e le cache rigenerabili.
fn skip_in_backup(rel: &Path) -> bool {
    rel.components().any(|c| {
        let n = c.as_os_str().to_string_lossy();
        n == "session.lock" || n == ".paper-remapped" || n == "libraries" || n == "cache"
    })
}

/// Aggiunge ricorsivamente `dir` all'archivio con nome `name`, saltando i
/// file esclusi e i symlink (che in un restore sarebbero comunque scartati).
fn append_dir_filtered<W: std::io::Write>(
    tar: &mut Builder<W>,
    base: &Path,
    name: &str,
) -> Result<()> {
    let root = base.join(name);
    let mut stack = vec![root.clone()];
    while let Some(current) = stack.pop() {
        let rel = current.strip_prefix(base).unwrap_or(&current).to_path_buf();
        if skip_in_backup(&rel) {
            continue;
        }
        let meta = std::fs::symlink_metadata(&current)?;
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            tar.append_dir(&rel, &current)
                .with_context(|| format!("Errore archiviando '{}'", current.display()))?;
            for entry in std::fs::read_dir(&current)?.flatten() {
                stack.push(entry.path());
            }
        } else if meta.is_file() {
            tar.append_path_with_name(&current, &rel)
                .with_context(|| format!("Errore archiviando '{}'", current.display()))?;
        }
    }
    Ok(())
}

fn create_world_backup_blocking(server_dir: &Path) -> Result<(PathBuf, PathBuf)> {
    let backups_dir = server_dir.join(BACKUPS_DIR_NAME);
    std::fs::create_dir_all(&backups_dir)?;

    let now = std::time::SystemTime::now()
        .duration_since(std::time::SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();

    let backup_filename = format!("world_backup_{}.tar.gz", now);
    let backup_path = backups_dir.join(&backup_filename);
    // Scrittura su file temporaneo: se il processo muore a metà compressione
    // non resta un backup troncato col nome definitivo (che sembrerebbe valido).
    let tmp_path = backups_dir.join(format!("{}.tmp", backup_filename));

    let result: Result<()> = (|| {
        let tar_gz = std::fs::File::create(&tmp_path).with_context(|| {
            format!(
                "Impossibile creare il file di backup '{}'",
                tmp_path.display()
            )
        })?;
        let enc = GzEncoder::new(tar_gz, Compression::default());
        let mut tar = Builder::new(enc);

        let (dirs, files) = backup_entries(server_dir);
        let mut found_world = false;
        for (i, folder_name) in dirs.iter().enumerate() {
            let folder_path = server_dir.join(folder_name);
            if folder_path.is_dir() {
                if i == 0 {
                    found_world = true;
                }
                append_dir_filtered(&mut tar, server_dir, folder_name)?;
            }
        }
        if !found_world {
            anyhow::bail!(
                "Cartella del mondo '{}' non trovata in {}: niente da salvare.",
                dirs[0],
                server_dir.display()
            );
        }

        for file_name in files {
            let file_path = server_dir.join(file_name);
            if file_path.is_file() {
                tar.append_path_with_name(&file_path, file_name)
                    .with_context(|| format!("Errore archiviando '{}'", file_path.display()))?;
            }
        }

        let enc = tar
            .into_inner()
            .context("Chiusura dell'archivio tar fallita")?;
        let file = enc.finish().context("Chiusura gzip fallita")?;
        let _ = file.sync_all();

        // Il backup è completo solo ora: rename atomico al nome definitivo.
        std::fs::rename(&tmp_path, &backup_path).with_context(|| {
            format!(
                "Impossibile rinominare '{}' in '{}'",
                tmp_path.display(),
                backup_path.display()
            )
        })?;
        Ok(())
    })();

    if result.is_err() {
        let _ = std::fs::remove_file(&tmp_path);
    }
    result?;

    Ok((backup_path, backups_dir))
}

/// true se il file è un backup GSMM (world_backup_*.tar.gz): il prune non deve
/// mai cancellare archivi di altro tipo che l'utente tiene nella stessa cartella.
pub(crate) fn is_gsmm_backup(path: &Path) -> bool {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    name.starts_with("world_backup_") && name.ends_with(".tar.gz")
}

/// Elimina i backup più vecchi oltre il limite `keep`.
pub fn prune_old_backups(backups_dir: &Path, keep: usize) -> Result<()> {
    if keep == 0 {
        return Ok(());
    }
    // Rimuove i residui .tmp di backup falliti/interrotti: il lock backup↔restore
    // garantisce che nessun backup sia in corso in questo momento.
    for entry in std::fs::read_dir(backups_dir)?.flatten() {
        let name = entry.file_name().to_string_lossy().to_lowercase();
        if name.starts_with("world_backup_") && name.ends_with(".tmp") {
            let _ = std::fs::remove_file(entry.path());
        }
    }
    let mut backups: Vec<PathBuf> = std::fs::read_dir(backups_dir)?
        .flatten()
        .map(|e| e.path())
        .filter(|p| is_gsmm_backup(p))
        .collect();
    // Il nome contiene il timestamp: l'ordine lessicografico è cronologico
    backups.sort();
    while backups.len() > keep {
        let oldest = backups.remove(0);
        let _ = std::fs::remove_file(&oldest);
        println!(
            "{}",
            format!(
                "• Vecchio backup rimosso: {}",
                oldest.file_name().unwrap_or_default().to_string_lossy()
            )
            .bright_black()
        );
    }
    Ok(())
}

/// Elenca i backup disponibili (nome file + dimensione MB).
pub async fn list_backups(server_dir: &Path) -> Result<Vec<(String, f64)>> {
    let backups_dir = server_dir.join(BACKUPS_DIR_NAME);
    let mut list = Vec::new();
    if !backups_dir.exists() {
        return Ok(list);
    }
    let mut entries = tokio::fs::read_dir(&backups_dir).await?;
    while let Some(entry) = entries.next_entry().await? {
        let path = entry.path();
        if is_gsmm_backup(&path) {
            let size =
                entry.metadata().await.map(|m| m.len()).unwrap_or(0) as f64 / 1024.0 / 1024.0;
            list.push((
                path.file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_string(),
                size,
            ));
        }
    }
    list.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(list)
}

/// Ripristina un backup nella directory del server, sovrascrivendo mondo e config.
/// Richiede il server fermo e scarta eventuali entry non sicure (path assoluti,
/// `..`, symlink/hardlink: i mondi Minecraft non li contengono e un symlink
/// potrebbe reindirizzare la scrittura fuori dalla directory server).
pub async fn restore_world_backup(
    server_dir: &Path,
    backup_file: &Path,
    skip_confirm: bool,
) -> Result<()> {
    let _guard = BACKUP_RESTORE_LOCK.lock().await;

    // Se il file non esiste direttamente, prova relativo alla cartella backups/
    let resolved: PathBuf = if backup_file.exists() {
        backup_file.to_path_buf()
    } else {
        let candidate = server_dir.join(BACKUPS_DIR_NAME).join(backup_file);
        if candidate.exists() {
            candidate
        } else {
            anyhow::bail!("Backup '{}' non trovato.", backup_file.display());
        }
    };

    if !skip_confirm {
        let proceed = inquire::Confirm::new(&format!(
            "Il ripristino SOVRASCRIVERÀ il mondo e le config attuali con '{}'. Continuare?",
            resolved.display()
        ))
        .with_default(false)
        .prompt()
        .map_err(|e| anyhow::anyhow!("Prompt annullato: {}", e))?;
        if !proceed {
            anyhow::bail!("Ripristino annullato.");
        }
    }

    // Non ripristinare con il server acceso (in qualunque processo GSMM)
    if let Some(pid) = crate::core::process::running_java_pid(server_dir) {
        anyhow::bail!(
            "Il server risulta in esecuzione (PID {}). Arrestalo prima di ripristinare un backup.",
            pid
        );
    }

    println!("Ripristino di '{}' in corso...", resolved.display());
    let dir = server_dir.to_path_buf();
    let file = resolved.clone();
    tokio::task::spawn_blocking(move || restore_blocking(&dir, &file))
        .await
        .with_context(|| "Task di ripristino terminato in modo anomalo")??;

    println!("{}", "✓ Backup ripristinato con successo.".green().bold());
    Ok(())
}

/// Nomi di primo livello (cartelle e file) contenuti nell'archivio.
fn archive_top_level(backup_file: &Path) -> Result<std::collections::BTreeSet<String>> {
    let file = std::fs::File::open(backup_file)
        .with_context(|| format!("Impossibile aprire '{}'", backup_file.display()))?;
    let mut archive = Archive::new(GzDecoder::new(file));
    let mut out = std::collections::BTreeSet::new();
    for entry in archive.entries().context("Lettura archivio fallita")? {
        let entry = entry.context("Lettura entry fallita")?;
        let path = entry.path()?.to_path_buf();
        if !is_safe_entry(&path) {
            continue;
        }
        if let Some(Component::Normal(first)) = path
            .components()
            .find(|c| matches!(c, Component::Normal(_)))
        {
            out.insert(first.to_string_lossy().to_string());
        }
    }
    Ok(out)
}

/// Ripristino "a scambio": ciò che l'archivio sostituisce viene prima spostato
/// da parte, poi si estrae. Prima l'estrazione avveniva SOPRA il mondo
/// esistente: i region file creati dopo il backup restavano e il mondo
/// diventava un misto di vecchio e nuovo. In caso di errore si torna indietro.
fn restore_blocking(server_dir: &Path, backup_file: &Path) -> Result<()> {
    let top = archive_top_level(backup_file)?;
    if top.is_empty() {
        anyhow::bail!("L'archivio non contiene file ripristinabili.");
    }
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let mut moved: Vec<(PathBuf, PathBuf)> = Vec::new();
    for name in &top {
        let current = server_dir.join(name);
        if current.exists() {
            let aside = server_dir.join(format!(".gsmm-restore-{}-{}", stamp, name));
            std::fs::rename(&current, &aside).with_context(|| {
                format!(
                    "Impossibile spostare '{}' prima del ripristino",
                    current.display()
                )
            })?;
            moved.push((current, aside));
        }
    }

    match extract_archive(server_dir, backup_file) {
        Ok(()) => {
            for (_, aside) in moved {
                let _ = if aside.is_dir() {
                    std::fs::remove_dir_all(&aside)
                } else {
                    std::fs::remove_file(&aside)
                };
            }
            Ok(())
        }
        Err(e) => {
            // Rollback: rimuovi l'estrazione parziale e rimetti i file originali
            for name in &top {
                let partial = server_dir.join(name);
                if partial.is_dir() {
                    let _ = std::fs::remove_dir_all(&partial);
                } else if partial.exists() {
                    let _ = std::fs::remove_file(&partial);
                }
            }
            for (original, aside) in moved {
                let _ = std::fs::rename(&aside, &original);
            }
            Err(e.context("Ripristino fallito: i file originali sono stati rimessi al loro posto"))
        }
    }
}

fn extract_archive(server_dir: &Path, backup_file: &Path) -> Result<()> {
    let file = std::fs::File::open(backup_file)
        .with_context(|| format!("Impossibile aprire '{}'", backup_file.display()))?;
    let gz = GzDecoder::new(file);
    let mut archive = Archive::new(gz);

    for entry in archive
        .entries()
        .with_context(|| "Lettura archivio fallita")?
    {
        let mut entry = entry.with_context(|| "Lettura entry fallita")?;
        let path = entry.path()?.to_path_buf();

        // Sicurezza: solo path relativi e contenuti nella dir server
        if !is_safe_entry(&path) {
            println!(
                "{}",
                format!("⚠ Entry scartata per sicurezza: {}", path.display()).yellow()
            );
            continue;
        }

        // Tar-slip: scarta symlink e hardlink. `Entry::unpack` NON valida il
        // target dei link: un symlink creato dentro world/ potrebbe puntare
        // fuori dalla directory server.
        let entry_type = entry.header().entry_type();
        if entry_type.is_symlink() || entry_type.is_hard_link() {
            println!(
                "{}",
                format!(
                    "⚠ Entry symlink/hardlink scartata per sicurezza: {}",
                    path.display()
                )
                .yellow()
            );
            continue;
        }

        // unpack_in verifica che il path resti dentro server_dir
        // (difesa in profondità oltre a is_safe_entry).
        entry
            .unpack_in(server_dir)
            .with_context(|| format!("Impossibile estrarre '{}'", path.display()))?;
    }

    Ok(())
}

/// true se il path è relativo e non contiene `..` né componenti assoluti.
fn is_safe_entry(path: &Path) -> bool {
    if path.is_absolute() {
        return false;
    }
    path.components()
        .all(|c| matches!(c, Component::Normal(_) | Component::CurDir))
}

/// Legge l'intestazione di un file per verificare che sembri gzip (debug restore).
#[allow(dead_code)]
fn looks_like_gzip(path: &Path) -> bool {
    let mut buf = [0u8; 2];
    std::fs::File::open(path)
        .and_then(|mut f| f.read_exact(&mut buf))
        .map(|_| buf == [0x1f, 0x8b])
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn temp_server_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("gsmm-test-bk-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(dir.join("world/region")).unwrap();
        std::fs::write(dir.join("world/region/r.0.0.mca"), b"chunkdata").unwrap();
        std::fs::write(dir.join("server.properties"), "server-port=25565\n").unwrap();
        dir
    }

    #[test]
    fn backup_and_restore_roundtrip() {
        let dir = temp_server_dir();
        let backup = create_world_backup_blocking(&dir).unwrap().0;
        assert!(backup.exists());

        // "Distruggi" il mondo e ripristina
        std::fs::remove_dir_all(dir.join("world")).unwrap();
        assert!(!dir.join("world").exists());

        restore_blocking(&dir, &backup).unwrap();
        assert!(dir.join("world/region/r.0.0.mca").exists());
        assert!(dir.join("server.properties").exists());
        assert_eq!(
            std::fs::read_to_string(dir.join("server.properties")).unwrap(),
            "server-port=25565\n"
        );

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn restore_removes_files_created_after_backup() {
        let dir = temp_server_dir();
        let backup = create_world_backup_blocking(&dir).unwrap().0;
        // Chunk generato DOPO il backup: dopo il ripristino non deve esserci
        std::fs::write(dir.join("world/region/r.9.9.mca"), b"nuovo").unwrap();
        std::fs::write(dir.join("world/region/r.0.0.mca"), b"modificato").unwrap();
        restore_blocking(&dir, &backup).unwrap();
        assert!(!dir.join("world/region/r.9.9.mca").exists());
        assert_eq!(
            std::fs::read(dir.join("world/region/r.0.0.mca")).unwrap(),
            b"chunkdata"
        );
        // Nessuna cartella temporanea rimasta
        let leftovers: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with(".gsmm-restore"))
            .collect();
        assert!(leftovers.is_empty());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn backup_uses_level_name_and_skips_session_lock() {
        let dir = std::env::temp_dir().join(format!("gsmm-test-bk-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(dir.join("survival/region")).unwrap();
        std::fs::create_dir_all(dir.join("plugins/Essentials")).unwrap();
        std::fs::write(dir.join("survival/region/r.0.0.mca"), b"x").unwrap();
        std::fs::write(dir.join("survival/session.lock"), b"lock").unwrap();
        std::fs::write(dir.join("plugins/Essentials/config.yml"), b"a: 1").unwrap();
        std::fs::write(dir.join("server.properties"), "level-name=survival\n").unwrap();
        std::fs::write(dir.join("ops.json"), "[]").unwrap();
        let backup = create_world_backup_blocking(&dir).unwrap().0;
        let top = archive_top_level(&backup).unwrap();
        assert!(top.contains("survival"));
        assert!(top.contains("plugins"));
        assert!(top.contains("ops.json"));
        let file = std::fs::File::open(&backup).unwrap();
        let mut ar = Archive::new(GzDecoder::new(file));
        let names: Vec<String> = ar
            .entries()
            .unwrap()
            .map(|e| e.unwrap().path().unwrap().to_string_lossy().to_string())
            .collect();
        assert!(!names.iter().any(|n| n.ends_with("session.lock")));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn backup_without_world_fails() {
        let dir = std::env::temp_dir().join(format!("gsmm-test-bk-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(create_world_backup_blocking(&dir).is_err());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn prune_keeps_newest() {
        let dir = temp_server_dir();
        let backups = dir.join(BACKUPS_DIR_NAME);
        std::fs::create_dir_all(&backups).unwrap();
        for name in [
            "world_backup_100.tar.gz",
            "world_backup_300.tar.gz",
            "world_backup_200.tar.gz",
        ] {
            std::fs::write(backups.join(name), b"x").unwrap();
        }
        prune_old_backups(&backups, 2).unwrap();
        let remaining: Vec<String> = std::fs::read_dir(&backups)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().to_string())
            .collect();
        assert_eq!(remaining.len(), 2);
        assert!(remaining.contains(&"world_backup_200.tar.gz".to_string()));
        assert!(remaining.contains(&"world_backup_300.tar.gz".to_string()));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn prune_ignores_foreign_gz_files() {
        let dir = temp_server_dir();
        let backups = dir.join(BACKUPS_DIR_NAME);
        std::fs::create_dir_all(&backups).unwrap();
        for name in [
            "world_backup_100.tar.gz",
            "world_backup_200.tar.gz",
            "mioarchivio_personale.tar.gz",
        ] {
            std::fs::write(backups.join(name), b"x").unwrap();
        }
        prune_old_backups(&backups, 1).unwrap();
        let remaining: Vec<String> = std::fs::read_dir(&backups)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().to_string())
            .collect();
        // Il file dell'utente non è toccato; resta solo il backup più recente
        assert!(remaining.contains(&"mioarchivio_personale.tar.gz".to_string()));
        assert_eq!(remaining.len(), 2);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn unsafe_tar_entries_are_rejected() {
        assert!(!is_safe_entry(Path::new("../evil.txt")));
        assert!(!is_safe_entry(Path::new("/etc/passwd")));
        assert!(is_safe_entry(Path::new("world/region/r.0.0.mca")));
        assert!(is_safe_entry(Path::new("server.properties")));
    }
}
