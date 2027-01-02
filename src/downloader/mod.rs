pub mod fabric;
pub mod forge;
pub mod modrinth;
pub mod modupdate;
pub mod mojang;
pub mod neoforge;
pub mod papermc;
pub mod purpur;

use anyhow::{Context, Result};
use futures_util::StreamExt;
use indicatif::{ProgressBar, ProgressStyle};
use reqwest::Client;
use std::path::Path;
use std::time::Duration;
use tokio::fs::File;
use tokio::io::AsyncWriteExt;

/// URL di contatto del progetto, incluso nello User-Agent.
pub const PROJECT_URL: &str = "https://github.com/PlayerintheBUG/GSMM";

/// User-Agent canonico di GSMM. PaperMC (Fill v3) e Modrinth richiedono che
/// identifichi il software E contenga un contatto (URL o email).
pub fn user_agent() -> String {
    format!("GSMM/{} (+{})", env!("CARGO_PKG_VERSION"), PROJECT_URL)
}

/// Scarica e installa il server per il loader richiesto. Unico punto usato da
/// init, upgrade e dai wizard (prima la stessa `match` era copiata 4 volte).
pub async fn install_loader(
    loader: &crate::core::config::LoaderType,
    mc_version: &str,
    target_dir: &Path,
    java_path: Option<&str>,
) -> Result<ServerInstall> {
    use crate::core::config::LoaderType;
    match loader {
        LoaderType::Vanilla => {
            mojang::MojangClient::new()
                .download_server(mc_version, target_dir)
                .await
        }
        LoaderType::Paper => {
            papermc::PaperClient::new("paper")
                .download_latest_build(mc_version, target_dir)
                .await
        }
        LoaderType::Purpur => {
            purpur::PurpurClient::new()
                .download_latest_build(mc_version, target_dir)
                .await
        }
        LoaderType::Fabric => {
            fabric::FabricClient::new()
                .download_server(mc_version, target_dir)
                .await
        }
        LoaderType::NeoForge => {
            neoforge::NeoForgeClient::new()
                .download_and_install(mc_version, target_dir, java_path)
                .await
        }
        LoaderType::Forge => {
            forge::ForgeClient::new()
                .download_and_install(mc_version, target_dir, java_path)
                .await
        }
    }
}

/// Ultima release di Minecraft dal manifest Mojang, con fallback costante
/// se la rete non è disponibile.
pub async fn latest_release_or_fallback() -> String {
    match mojang::MojangClient::new().get_manifest().await {
        Ok(m) => m.latest.release,
        Err(_) => crate::core::mcversion::FALLBACK_MC_VERSION.to_string(),
    }
}

/// true se il file inizia con la firma ZIP ("PK"): un jar valido la ha sempre.
/// Usato quando l'API non fornisce un hash (es. Fabric), per non salvare
/// come server.jar una pagina di errore HTML.
pub fn looks_like_jar(path: &Path) -> bool {
    use std::io::Read;
    let mut buf = [0u8; 2];
    std::fs::File::open(path)
        .and_then(|mut f| f.read_exact(&mut buf))
        .map(|_| &buf == b"PK")
        .unwrap_or(false)
}

/// Client HTTP condiviso: UA, timeout di connessione e timeout di lettura per-chunk.
/// (Il timeout di lettura è "idle", quindi non tronca i download lunghi ma blocca gli hang.)
pub fn http_client() -> Client {
    Client::builder()
        .user_agent(user_agent())
        .connect_timeout(Duration::from_secs(10))
        .read_timeout(Duration::from_secs(30))
        .build()
        .expect("Impossibile creare il client HTTP")
}

/// Esito di un'installazione server: il jar principale e, per i launcher moderni
/// (Forge/NeoForge 1.17+), il file @args da passare a java al posto di `-jar`.
#[derive(Debug, Clone, Default)]
pub struct ServerInstall {
    pub jar: String,
    pub launch_args_file: Option<String>,
}

impl ServerInstall {
    pub fn plain_jar(jar: &str) -> Self {
        Self {
            jar: jar.to_string(),
            launch_args_file: None,
        }
    }
}

/// Cerca ricorsivamente in `dir/libraries` un file `{unix,windows}_args.txt`
/// generato dagli installer Forge/NeoForge moderni. Restituisce il più recente.
pub fn find_launcher_args_file(dir: &Path) -> Option<String> {
    let want = if cfg!(target_os = "windows") {
        "windows_args.txt"
    } else {
        "unix_args.txt"
    };
    let libs = dir.join("libraries");
    let mut best: Option<(std::time::SystemTime, String)> = None;
    let mut stack = vec![libs];
    while let Some(current) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&current) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.file_name().map(|f| f == want).unwrap_or(false) {
                let modified = entry
                    .metadata()
                    .and_then(|m| m.modified())
                    .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
                let rel = path
                    .strip_prefix(dir)
                    .unwrap_or(&path)
                    .to_string_lossy()
                    .to_string();
                if best.as_ref().map(|(t, _)| modified > *t).unwrap_or(true) {
                    best = Some((modified, rel));
                }
            }
        }
    }
    best.map(|(_, rel)| rel)
}

pub async fn download_file_with_progress(
    client: &Client,
    url: &str,
    target_path: &Path,
    label: &str,
) -> Result<()> {
    let res = client
        .get(url)
        .send()
        .await
        .with_context(|| format!("Errore nella richiesta di download da: {}", url))?;

    if !res.status().is_success() {
        anyhow::bail!("Download fallito con stato HTTP {}: {}", res.status(), url);
    }

    let total_size = res.content_length().unwrap_or(0);

    // La progress bar scrive su stderr: va bene in CLI, ma se stderr non è un TTY
    // (es. processo avviato da systemd o dalla Web UI) la nascondiamo.
    let pb = ProgressBar::new(total_size);
    if !pb.is_hidden() {
        pb.set_style(
            ProgressStyle::default_bar()
                .template("{spinner:.green} [{elapsed_precise}] [{wide_bar:.cyan/blue}] {bytes}/{total_bytes} ({eta}) {msg}")
                .expect("Progress bar template error")
                .progress_chars("#>-"),
        );
        pb.set_message(label.to_string());
    } else {
        pb.set_draw_target(indicatif::ProgressDrawTarget::hidden());
    }

    if let Some(parent) = target_path.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }

    // Scrittura su file temporaneo + rename: un download interrotto non lascia
    // un file di destinazione corrotto/troncato.
    let tmp_path = target_path.with_extension("gsmm-part");
    let mut file = File::create(&tmp_path)
        .await
        .with_context(|| format!("Impossibile creare il file target: {}", tmp_path.display()))?;

    let mut stream = res.bytes_stream();
    let mut downloaded: u64 = 0;

    while let Some(item) = stream.next().await {
        let chunk = item.context("Errore durante la lettura dello stream di download")?;
        file.write_all(&chunk)
            .await
            .context("Errore nella scrittura su disco")?;
        downloaded += chunk.len() as u64;
        pb.set_position(downloaded);
    }

    file.flush().await?;
    drop(file);
    tokio::fs::rename(&tmp_path, target_path)
        .await
        .with_context(|| format!("Impossibile finalizzare il file: {}", target_path.display()))?;
    pb.finish_with_message(format!("✓ {} completato", label));

    Ok(())
}

/// Calcola l'hash SHA-1 di un file (usato per verificare i jar scaricati da Mojang).
pub fn sha1_file(path: &Path) -> Result<String> {
    use sha1::{Digest, Sha1};
    let mut file = std::fs::File::open(path).with_context(|| {
        format!(
            "Impossibile aprire '{}' per la verifica SHA-1",
            path.display()
        )
    })?;
    let mut hasher = Sha1::new();
    std::io::copy(&mut file, &mut hasher).context("Lettura file per SHA-1 fallita")?;
    Ok(hex_encode(&hasher.finalize()))
}

/// Calcola l'hash SHA-256 di un file (usato per i jar PaperMC via Fill API).
pub fn sha256_file(path: &Path) -> Result<String> {
    use sha2::{Digest, Sha256};
    let mut file = std::fs::File::open(path).with_context(|| {
        format!(
            "Impossibile aprire '{}' per la verifica SHA-256",
            path.display()
        )
    })?;
    let mut hasher = Sha256::new();
    std::io::copy(&mut file, &mut hasher).context("Lettura file per SHA-256 fallita")?;
    Ok(hex_encode(&hasher.finalize()))
}

/// Calcola l'hash SHA-512 di un file (Modrinth).
pub fn sha512_file(path: &Path) -> Result<String> {
    use sha2::{Digest, Sha512};
    let mut file = std::fs::File::open(path).with_context(|| {
        format!(
            "Impossibile aprire '{}' per la verifica SHA-512",
            path.display()
        )
    })?;
    let mut hasher = Sha512::new();
    std::io::copy(&mut file, &mut hasher).context("Lettura file per SHA-512 fallita")?;
    Ok(hex_encode(&hasher.finalize()))
}

/// Calcola l'hash MD5 di un file (l'unico fornito dall'API Purpur).
pub fn md5_file(path: &Path) -> Result<String> {
    use md5::{Digest, Md5};
    let mut file = std::fs::File::open(path).with_context(|| {
        format!(
            "Impossibile aprire '{}' per la verifica MD5",
            path.display()
        )
    })?;
    let mut hasher = Md5::new();
    std::io::copy(&mut file, &mut hasher).context("Lettura file per MD5 fallita")?;
    Ok(hex_encode(&hasher.finalize()))
}

fn hex_encode(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{:02x}", b)).collect()
}

/// Verifica che l'hash del file scaricato corrisponda a quello atteso.
pub fn verify_hash(path: &Path, expected: &str, algo: &str) -> Result<()> {
    let actual = match algo {
        "sha1" => sha1_file(path)?,
        "sha256" => sha256_file(path)?,
        "sha512" => sha512_file(path)?,
        "md5" => md5_file(path)?,
        other => anyhow::bail!("Algoritmo di hash non supportato: {}", other),
    };
    if !actual.eq_ignore_ascii_case(expected) {
        let _ = std::fs::remove_file(path);
        anyhow::bail!(
            "Verifica integrità fallita per '{}' (atteso {} {}, calcolato {}). File eliminato.",
            path.display(),
            algo,
            expected,
            actual
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_verification_detects_mismatch() {
        let dir = std::env::temp_dir().join(format!("gsmm-test-hash-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("file.jar");
        std::fs::write(&path, b"hello gsmm").unwrap();

        let real_sha1 = sha1_file(&path).unwrap();
        assert_eq!(real_sha1.len(), 40);
        verify_hash(&path, &real_sha1, "sha1").unwrap(); // ok

        // Hash errato → errore E file eliminato
        assert!(verify_hash(&path, "0".repeat(40).as_str(), "sha1").is_err());
        assert!(!path.exists());

        let real_sha256 = {
            std::fs::write(&path, b"hello gsmm").unwrap();
            sha256_file(&path).unwrap()
        };
        assert_eq!(real_sha256.len(), 64);
        verify_hash(&path, &real_sha256, "sha256").unwrap();
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn server_install_plain_jar() {
        let si = ServerInstall::plain_jar("server.jar");
        assert_eq!(si.jar, "server.jar");
        assert!(si.launch_args_file.is_none());
    }
}
