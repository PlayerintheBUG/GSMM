use anyhow::{Context, Result};
use colored::Colorize;
use regex::Regex;
use std::path::Path;
use tokio::process::Command;

use super::{download_file_with_progress, http_client, ServerInstall};
use crate::core::java::detect_java_for_mc;

pub struct NeoForgeClient {
    client: reqwest::Client,
}

impl NeoForgeClient {
    pub fn new() -> Self {
        Self {
            client: http_client(),
        }
    }

    pub async fn download_and_install(
        &self,
        mc_version: &str,
        target_dir: &Path,
        java_path: Option<&str>,
    ) -> Result<ServerInstall> {
        let java = detect_java_for_mc(java_path, mc_version)?;

        // Mapping versioning NeoForge: MC 1.21.1 -> 21.1.x, MC 1.20.4 -> 20.4.x.
        // Servono ESATTAMENTE i primi due segmenti: un semplice starts_with("20")
        // per MC "1.20" matchava anche i rami 20.2.x / 20.4.x / 20.6.x.
        let neo_prefix = match mc_version.split('.').collect::<Vec<&str>>()[..] {
            ["1", minor, patch] => format!("{}.{}.", minor, patch),
            _ => anyhow::bail!(
                "Specifica una versione Minecraft completa (es. 1.21.1) per NeoForge: '{}' non è mappabile a un ramo NeoForge.",
                mc_version
            ),
        };

        println!("Ricerca versione NeoForge per MC {}...", mc_version);
        let metadata_url =
            "https://maven.neoforged.net/releases/net/neoforged/neoforge/maven-metadata.xml";
        let xml_res = self.client.get(metadata_url).send().await?.text().await?;

        let re = Regex::new(r"<version>([^<]+)</version>")?;
        let mut matched_versions: Vec<String> = re
            .captures_iter(&xml_res)
            .filter_map(|cap| cap.get(1).map(|m| m.as_str().to_string()))
            .filter(|v| v.starts_with(&neo_prefix))
            .collect();

        if matched_versions.is_empty() {
            anyhow::bail!(
                "Nessuna versione NeoForge trovata per Minecraft {}",
                mc_version
            );
        }

        // Ordina numericamente: maven-metadata.xml NON garantisce l'ordine
        // (pop() su lista non ordinata poteva scegliere una versione vecchia).
        matched_versions.sort_by(|a, b| {
            let parse =
                |s: &str| -> Vec<u32> { s.split('.').filter_map(|p| p.parse().ok()).collect() };
            parse(a).cmp(&parse(b))
        });
        let latest_neo_version = matched_versions.pop().unwrap();
        let installer_name = format!("neoforge-{}-installer.jar", latest_neo_version);
        let installer_url = format!(
            "https://maven.neoforged.net/releases/net/neoforged/neoforge/{}/{}",
            latest_neo_version, installer_name
        );

        let installer_path = target_dir.join(&installer_name);
        download_file_with_progress(
            &self.client,
            &installer_url,
            &installer_path,
            &format!("NeoForge {} Installer", latest_neo_version),
        )
        .await?;

        println!("Esecuzione dell'installer NeoForge headless (può richiedere qualche minuto)...");
        let output = Command::new(&java.path)
            .current_dir(target_dir)
            .arg("-jar")
            .arg(&installer_name)
            .arg("--installServer")
            .output()
            .await
            .with_context(|| "Errore durante l'esecuzione dell'installer NeoForge")?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let stdout = String::from_utf8_lossy(&output.stdout);
            let tail = stderr
                .lines()
                .chain(stdout.lines())
                .last()
                .unwrap_or("")
                .to_string();
            anyhow::bail!(
                "L'installer NeoForge ha restituito un errore. Ultimo output: {}",
                tail
            );
        }

        // Cleanup installer
        let _ = tokio::fs::remove_file(&installer_path).await;
        let _ = tokio::fs::remove_file(target_dir.join("neoforge-installer.jar.log")).await;

        // Launcher moderno: file @args generato dall'installer
        if let Some(args_rel) = super::find_launcher_args_file(target_dir) {
            println!(
                "{}",
                format!(
                    "✓ NeoForge {} installato (launcher moderno, args: {}).",
                    latest_neo_version, args_rel
                )
                .green()
            );
            return Ok(ServerInstall {
                jar: format!("neoforge-{}-universal.jar", latest_neo_version),
                launch_args_file: Some(args_rel),
            });
        }

        anyhow::bail!(
            "Installer NeoForge completato ma nessun launcher riconosciuto in {}",
            target_dir.display()
        )
    }
}
