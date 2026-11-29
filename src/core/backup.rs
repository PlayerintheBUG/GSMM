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

    let running = if let Some(mgr) = manager {
        let r = mgr.is_running().await;
        if r {
            println!(
                "{}",
                "• Server attivo: save-off + save-all flush per un backup consistente...".cyan()
            );
            // save-off impedisce l'autosave durante la lettura dei chunk; il flush
            // forza la scrittura su disco di tutto ciò che è in memoria.
            let _ = mgr.send_command("save-off").await;
            let _ = mgr.send_command("save-all flush").await;
            // Tempo per il flush: il comando è asincrono lato Minecraft
            tokio::time::sleep(std::time::Duration::from_secs(3)).await;
        }
        r
    } else {
        false
    };

    // La compressione tar.gz è CPU/IO bound: eseguita fuori dal runtime async
    let dir = server_dir.to_path_buf();
    let result = tokio::task::spawn_blocking(move || create_world_backup_blocking(&dir))
        .await
        .with_context(|| "Task di backup terminato in modo anomalo");

    // Riattiva l'autosave anche se il backup è fallito
    if running {
        if let Some(mgr) = manager {
            let _ = mgr.send_command("save-on").await;
        }
    }

    let (backup_path, backups_dir) = result??;

    prune_old_backups(&backups_dir, keep)?;

    Ok(backup_path)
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

        // Cartelle mondo standard di Minecraft
        for folder_name in &["world", "world_nether", "world_the_end"] {
            let folder_path = server_dir.join(folder_name);
            if folder_path.exists() && folder_path.is_dir() {
                tar.append_dir_all(folder_name, &folder_path)
                    .with_context(|| {
                        format!(
                            "Errore durante l'archiviazione di '{}'",
                            folder_path.display()
                        )
                    })?;
            }
        }

        // Anche configurazioni chiave
        for file_name in &["server.properties", CONFIG_FILE_NAME] {
            let file_path = server_dir.join(file_name);
            if file_path.exists() && file_path.is_file() {
                if let Ok(mut f) = std::fs::File::open(&file_path) {
                    let _ = tar.append_file(file_name, &mut f);
                }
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
fn is_gsmm_backup(path: &Path) -> bool {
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

    // Guardia anti-doppio-avvio: non ripristinare con il server acceso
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
            if pid != std::process::id()
                && crate::core::metrics::process_alive(pid)
                && crate::core::metrics::pid_is_java(pid)
            {
                anyhow::bail!("Il server risulta in esecuzione (PID {}). Arrestalo prima di ripristinare un backup.", pid);
            }
        }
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

fn restore_blocking(server_dir: &Path, backup_file: &Path) -> Result<()> {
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
        // fuori dalla directory server e far scrivere le entry successive
        // (o un futuro autosave) in un percorso arbitrario.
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

        // unpack_in valida ULTIMIVAMENTE che il path resti dentro server_dir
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
