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

        let neo_prefix = neoforge_prefix(mc_version)?;

        println!("Ricerca versione NeoForge per MC {}...", mc_version);
        let metadata_url =
            "https://maven.neoforged.net/releases/net/neoforged/neoforge/maven-metadata.xml";
        let xml_res = self.client.get(metadata_url).send().await?.text().await?;

        let re = Regex::new(r"<version>([^<]+)</version>")?;
        let all: Vec<String> = re
            .captures_iter(&xml_res)
            .filter_map(|cap| cap.get(1).map(|m| m.as_str().to_string()))
            .collect();
        let latest_neo_version = pick_neoforge_version(&all, &neo_prefix).with_context(|| {
            format!(
                "Nessuna versione NeoForge trovata per Minecraft {}",
                mc_version
            )
        })?;
        if latest_neo_version.contains('-') {
            println!(
                "{}",
                format!(
                    "⚠ Per MC {} esistono solo build NeoForge beta: uso {}.",
                    mc_version, latest_neo_version
                )
                .yellow()
            );
        }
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

/// Prefisso delle versioni NeoForge per una versione di Minecraft.
///
/// - legacy `1.21.1` → `21.1.`, `1.21` → `21.0.`
/// - da 26.1 NeoForge usa 4 componenti con la versione MC davanti:
///   `26.1` → `26.1.0.`, `26.1.2` → `26.1.2.` (es. 26.1.0.10-beta)
pub fn neoforge_prefix(mc_version: &str) -> Result<String> {
    let v = crate::core::mcversion::McVersion::parse(mc_version)
        .filter(|v| v.suffix.is_none())
        .with_context(|| {
            format!(
                "'{}' non è una versione Minecraft supportata da NeoForge (es. 1.21.1 o 26.1)",
                mc_version
            )
        })?;
    if v.is_year_based() {
        Ok(format!("{}.{}.{}.", v.major, v.minor, v.patch))
    } else if v.major == 1 && (v.minor, v.patch) >= (20, 2) {
        Ok(format!("{}.{}.", v.minor, v.patch))
    } else {
        // Per 1.20.1 NeoForge pubblicava ancora l'artefatto "forge" (47.1.x):
        // usa il loader Forge per quella versione.
        anyhow::bail!(
            "Il loader NeoForge gestito da GSMM parte da Minecraft 1.20.2 (richiesto: {}). Per 1.20.1 usa Forge.",
            mc_version
        )
    }
}

/// Sceglie la versione NeoForge più recente con il prefisso dato, preferendo
/// le build stabili (senza suffisso tipo `-beta`) se ce ne sono.
pub fn pick_neoforge_version(all: &[String], prefix: &str) -> Option<String> {
    // Il prefisso deve combaciare per segmenti interi: "21.1." non deve
    // prendere "21.10.x" (starts_with su "21.1" senza punto lo farebbe).
    let matching: Vec<&String> = all.iter().filter(|v| v.starts_with(prefix)).collect();
    let numeric = |s: &str| -> Vec<u32> {
        s.split('-')
            .next()
            .unwrap_or("")
            .split('.')
            .filter_map(|p| p.parse().ok())
            .collect()
    };
    let has_stable = matching.iter().any(|v| !v.contains('-'));
    matching
        .into_iter()
        .filter(|v| !has_stable || !v.contains('-'))
        .max_by(|a, b| numeric(a).cmp(&numeric(b)))
        .cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefixes() {
        assert_eq!(neoforge_prefix("1.21.1").unwrap(), "21.1.");
        assert_eq!(neoforge_prefix("1.21").unwrap(), "21.0.");
        assert_eq!(neoforge_prefix("1.20.4").unwrap(), "20.4.");
        assert_eq!(neoforge_prefix("26.1").unwrap(), "26.1.0.");
        assert_eq!(neoforge_prefix("26.1.2").unwrap(), "26.1.2.");
        assert!(neoforge_prefix("1.16.5").is_err());
        assert!(neoforge_prefix("1.20.1").is_err());
        assert_eq!(neoforge_prefix("1.20.2").unwrap(), "20.2.");
        assert!(neoforge_prefix("26.1-snapshot-1").is_err());
    }

    #[test]
    fn picks_numeric_latest_and_prefers_stable() {
        let all: Vec<String> = [
            "21.1.9",
            "21.1.10",
            "21.1.100",
            "21.10.3",
            "20.4.200",
            "26.1.0.9-beta",
            "26.1.0.10-beta",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        assert_eq!(pick_neoforge_version(&all, "21.1.").unwrap(), "21.1.100");
        // Solo beta disponibili: la beta più recente (10 > 9 numericamente)
        assert_eq!(
            pick_neoforge_version(&all, "26.1.0.").unwrap(),
            "26.1.0.10-beta"
        );
        let mut with_stable = all.clone();
        with_stable.push("26.1.0.11".into());
        with_stable.push("26.1.0.12-beta".into());
        assert_eq!(
            pick_neoforge_version(&with_stable, "26.1.0.").unwrap(),
            "26.1.0.11"
        );
        assert!(pick_neoforge_version(&all, "27.1.0.").is_none());
    }
}
