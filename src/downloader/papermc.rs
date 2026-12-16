use anyhow::{Context, Result};
use colored::Colorize;
use serde::Deserialize;
use std::path::Path;

use super::{download_file_with_progress, http_client, verify_hash, ServerInstall};

/// PaperMC Fill API v3. La vecchia api.papermc.io/v2 è stata dismessa
/// (risponde `"error":"sunset"`), quindi non c'è più alcun fallback.
/// Fill richiede uno User-Agent con contatto: lo imposta `http_client()`.
const FILL_URL: &str = "https://fill.papermc.io/v3";

#[derive(Debug, Deserialize)]
struct FillBuild {
    id: u64,
    #[serde(default)]
    channel: Option<serde_json::Value>,
    downloads: FillDownloads,
}

#[derive(Debug, Deserialize)]
struct FillDownloads {
    #[serde(rename = "server:default")]
    server_default: Option<FillDownload>,
}

#[derive(Debug, Deserialize)]
struct FillDownload {
    #[allow(dead_code)]
    name: String,
    #[serde(default)]
    checksums: Option<FillChecksums>,
    url: String,
}

#[derive(Debug, Deserialize)]
struct FillChecksums {
    #[serde(default)]
    sha256: Option<String>,
}

impl FillBuild {
    /// Canale della build ("STABLE", "BETA", "ALPHA", ...), maiuscolo.
    fn channel_name(&self) -> String {
        self.channel
            .as_ref()
            .and_then(|c| {
                c.as_str()
                    .map(str::to_string)
                    .or_else(|| c.get("name").and_then(|n| n.as_str()).map(str::to_string))
            })
            .unwrap_or_else(|| "SCONOSCIUTO".to_string())
            .to_uppercase()
    }
}

/// Sceglie la build più recente con canale STABLE; se non ce ne sono
/// (versione appena uscita) ripiega sulla più recente in assoluto.
/// Restituisce anche se la build scelta è stabile.
fn pick_build(builds: Vec<FillBuild>) -> Option<(FillBuild, bool)> {
    let has_stable = builds.iter().any(|b| b.channel_name() == "STABLE");
    builds
        .into_iter()
        .filter(|b| b.downloads.server_default.is_some())
        .filter(|b| !has_stable || b.channel_name() == "STABLE")
        .max_by_key(|b| b.id)
        .map(|b| (b, has_stable))
}

pub struct PaperClient {
    client: reqwest::Client,
    project: String,
}

impl PaperClient {
    pub fn new(project: &str) -> Self {
        Self {
            client: http_client(),
            project: project.to_lowercase(),
        }
    }

    async fn list_builds(&self, mc_version: &str) -> Result<Vec<FillBuild>> {
        let url = format!(
            "{FILL_URL}/projects/{}/versions/{}/builds",
            self.project, mc_version
        );
        let res = self
            .client
            .get(&url)
            .send()
            .await
            .with_context(|| format!("PaperMC Fill API non raggiungibile ({})", url))?;
        if res.status() == reqwest::StatusCode::NOT_FOUND {
            anyhow::bail!(
                "{} non ha build per Minecraft {} (versione non ancora supportata?)",
                self.project,
                mc_version
            );
        }
        if !res.status().is_success() {
            anyhow::bail!("PaperMC Fill API ha risposto {} per {}", res.status(), url);
        }
        res.json()
            .await
            .context("Risposta della PaperMC Fill API non riconosciuta")
    }

    pub async fn download_latest_build(
        &self,
        mc_version: &str,
        target_dir: &Path,
    ) -> Result<ServerInstall> {
        let builds = self.list_builds(mc_version).await?;
        let (build, stable) = pick_build(builds).with_context(|| {
            format!(
                "Nessuna build scaricabile di {} per Minecraft {}",
                self.project, mc_version
            )
        })?;
        let channel = build.channel_name();
        if !stable {
            println!(
                "{}",
                format!(
                    "⚠ Nessuna build STABLE di {} per {}: uso la build {} (canale {}). PaperMC non dà supporto alle build sperimentali.",
                    self.project, mc_version, build.id, channel
                )
                .yellow()
                .bold()
            );
        }

        let download = build
            .downloads
            .server_default
            .expect("filtrata in pick_build");
        let jar_name = "server.jar";
        let target_path = target_dir.join(jar_name);

        println!(
            "Scaricamento {} {} (Build {}, canale {})...",
            self.project, mc_version, build.id, channel
        );
        download_file_with_progress(
            &self.client,
            &download.url,
            &target_path,
            &format!("{} {} build {}", self.project, mc_version, build.id),
        )
        .await?;

        match download.checksums.and_then(|c| c.sha256) {
            Some(expected) => {
                verify_hash(&target_path, &expected, "sha256")?;
                println!("{}", "✓ Verifica SHA-256 superata.".green());
            }
            None => {
                if !super::looks_like_jar(&target_path) {
                    let _ = std::fs::remove_file(&target_path);
                    anyhow::bail!("Il file scaricato da PaperMC non è un jar valido.");
                }
            }
        }

        Ok(ServerInstall::plain_jar(jar_name))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn builds(json: &str) -> Vec<FillBuild> {
        serde_json::from_str(json).unwrap()
    }

    const DL: &str = r#"{"server:default":{"name":"p.jar","url":"https://x/p.jar","checksums":{"sha256":"ab"}}}"#;

    #[test]
    fn picks_newest_stable_over_newer_alpha() {
        let json = format!(
            r#"[{{"id":30,"channel":"ALPHA","downloads":{DL}}},{{"id":25,"channel":"STABLE","downloads":{DL}}},{{"id":20,"channel":"STABLE","downloads":{DL}}}]"#
        );
        let (b, stable) = pick_build(builds(&json)).unwrap();
        assert_eq!(b.id, 25);
        assert!(stable);
    }

    #[test]
    fn falls_back_to_newest_when_no_stable() {
        let json = format!(
            r#"[{{"id":3,"channel":"BETA","downloads":{DL}}},{{"id":7,"channel":{{"name":"alpha"}},"downloads":{DL}}}]"#
        );
        let (b, stable) = pick_build(builds(&json)).unwrap();
        assert_eq!(b.id, 7);
        assert!(!stable);
        assert_eq!(b.channel_name(), "ALPHA");
    }
}
