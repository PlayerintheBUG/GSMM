use anyhow::{Context, Result};
use colored::Colorize;
use serde::Deserialize;
use std::path::Path;
use tokio::process::Command;

use super::{download_file_with_progress, http_client, verify_hash, ServerInstall};
use crate::core::java::detect_java_for_mc;

const FORGE_PROMOTIONS_URL: &str =
    "https://files.minecraftforge.net/net/minecraftforge/forge/promotions_slim.json";
const FORGE_MAVEN_URL: &str = "https://maven.minecraftforge.net/net/minecraftforge/forge";

#[derive(Debug, Deserialize)]
struct Promotions {
    promos: std::collections::HashMap<String, String>,
}

/// Cerca la build Forge (recommended, altrimenti latest) per la versione MC richiesta.
pub fn find_forge_build(
    promos: &std::collections::HashMap<String, String>,
    mc_version: &str,
) -> Option<String> {
    promos
        .get(&format!("{}-recommended", mc_version))
        .or_else(|| promos.get(&format!("{}-latest", mc_version)))
        .cloned()
}

pub struct ForgeClient {
    client: reqwest::Client,
}

impl ForgeClient {
    pub fn new() -> Self {
        Self {
            client: http_client(),
        }
    }

    async fn get_promotions(&self) -> Result<Promotions> {
        let promos: Promotions = self
            .client
            .get(FORGE_PROMOTIONS_URL)
            .send()
            .await?
            .json()
            .await
            .context("Impossibile leggere le promotions di Forge (files.minecraftforge.net)")?;
        Ok(promos)
    }

    pub async fn download_and_install(
        &self,
        mc_version: &str,
        target_dir: &Path,
        java_path: Option<&str>,
    ) -> Result<ServerInstall> {
        let java = detect_java_for_mc(java_path, mc_version)?;

        let promos = self.get_promotions().await?;
        let build = find_forge_build(&promos.promos, mc_version)
            .with_context(|| format!("Nessuna build Forge promossa trovata per Minecraft {} (Forge non supporta tutte le versioni)", mc_version))?;

        // La versione completa può contenere un suffisso di branch (es. "10.13.4.1614-1.7.10")
        let full_version = if build.contains('-') {
            build.clone()
        } else {
            format!("{}-{}", mc_version, build)
        };
        let installer_name = format!("forge-{}-installer.jar", full_version);
        let installer_url = format!("{}/{}/{}", FORGE_MAVEN_URL, full_version, installer_name);

        let installer_path = target_dir.join(&installer_name);
        println!(
            "Scaricamento Forge {} (installer)...",
            full_version.yellow()
        );
        download_file_with_progress(
            &self.client,
            &installer_url,
            &installer_path,
            &format!("Forge {} Installer", full_version),
        )
        .await?;

        // Verifica SHA-1 dal sidecar del maven (best effort, ma SOLO se la
        // risposta HTTP è un vero sidecar: un 404 con pagina HTML generava
        // un falso hash che portava a cancellare l'installer valido).
        let sha_url = format!("{}.sha1", installer_url);
        if let Ok(resp) = self.client.get(&sha_url).send().await {
            if resp.status().is_success() {
                if let Ok(expected) = resp.text().await {
                    let expected = expected.trim();
                    // Il sidecar può contenere solo l'hash (40/64 char) o
                    // "hash  filename": prendi il primo token.
                    let expected = expected.split_whitespace().next().unwrap_or("");
                    if expected.len() == 40 || expected.len() == 64 {
                        verify_hash(&installer_path, expected, "sha1")?;
                    }
                }
            }
        }

        println!("Esecuzione dell'installer Forge headless (può richiedere qualche minuto)...");
        let output = Command::new(&java.path)
            .current_dir(target_dir)
            .arg("-jar")
            .arg(&installer_name)
            .arg("--installServer")
            .output()
            .await
            .with_context(|| "Errore durante l'esecuzione dell'installer Forge")?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let stdout = String::from_utf8_lossy(&output.stdout);
            let tail: String = stderr
                .lines()
                .chain(stdout.lines())
                .last()
                .unwrap_or("")
                .to_string();
            anyhow::bail!(
                "L'installer Forge ha restituito un errore. Ultimo output: {}",
                tail
            );
        }

        // Cleanup installer
        let _ = tokio::fs::remove_file(&installer_path).await;

        // 1) Launcher moderno (1.17+): file @args in libraries/
        if let Some(args_rel) = super::find_launcher_args_file(target_dir) {
            println!(
                "{}",
                format!("✓ Forge installato (launcher moderno, args: {}).", args_rel).green()
            );
            return Ok(ServerInstall {
                jar: format!("forge-{}-universal.jar", full_version),
                launch_args_file: Some(args_rel),
            });
        }

        // 2) Launcher legacy (<=1.16): jar universale in root
        let universal = format!("forge-{}-universal.jar", full_version);
        if target_dir.join(&universal).exists() {
            println!(
                "{}",
                format!("✓ Forge installato (launcher legacy {}).", universal).green()
            );
            return Ok(ServerInstall::plain_jar(&universal));
        }

        // 3) Qualche versione genera direttamente un jar con nome diverso: cerca forge-*.jar in root
        if let Some(jar) = std::fs::read_dir(target_dir).ok().and_then(|entries| {
            entries
                .flatten()
                .filter_map(|e| {
                    let name = e.file_name().to_string_lossy().to_string();
                    (name.starts_with("forge-") && name.ends_with(".jar")).then_some(name)
                })
                .next()
        }) {
            println!("{}", format!("✓ Forge installato (jar {}).", jar).green());
            return Ok(ServerInstall::plain_jar(&jar));
        }

        anyhow::bail!(
            "Installazione Forge completata ma nessun launcher riconosciuto in {}",
            target_dir.display()
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forge_build_prefers_recommended() {
        let mut promos = std::collections::HashMap::new();
        promos.insert("1.21.1-latest".to_string(), "52.1.21".to_string());
        promos.insert("1.21.1-recommended".to_string(), "52.1.20".to_string());
        assert_eq!(find_forge_build(&promos, "1.21.1").unwrap(), "52.1.20");
    }

    #[test]
    fn forge_build_falls_back_to_latest() {
        let mut promos = std::collections::HashMap::new();
        promos.insert("1.20.1-latest".to_string(), "47.4.29".to_string());
        assert_eq!(find_forge_build(&promos, "1.20.1").unwrap(), "47.4.29");
    }

    #[test]
    fn forge_build_unknown_version_is_none() {
        let promos = std::collections::HashMap::new();
        assert!(find_forge_build(&promos, "1.2.3").is_none());
    }
}
