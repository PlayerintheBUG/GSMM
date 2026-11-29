use anyhow::{Context, Result};
use colored::Colorize;
use serde::Deserialize;
use std::path::Path;

use super::{download_file_with_progress, http_client, verify_hash, ServerInstall};

/// Progetto Paper: usa la nuova Fill API v3 (api.papermc.io v2 è in dismissione),
/// con fallback automatico alla vecchia v2 in caso di errore.
const FILL_URL: &str = "https://fill.papermc.io/v3";
const V2_URL: &str = "https://api.papermc.io/v2";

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

#[derive(Debug, Deserialize)]
#[allow(dead_code)]
struct ProjectVersionsResponse {
    versions: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct VersionBuildsResponse {
    builds: Vec<u32>,
}

#[derive(Debug, Deserialize)]
struct BuildInfoResponse {
    downloads: BuildDownloads,
}

#[derive(Debug, Deserialize)]
struct BuildDownloads {
    application: BuildApplication,
}

#[derive(Debug, Deserialize)]
struct BuildApplication {
    name: String,
    #[serde(default)]
    sha256: Option<String>,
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

    /// Scarica l'ultima build stabile via Fill API v3.
    /// Ritorna None se Fill non copre questo progetto/versione (→ fallback v2).
    async fn download_via_fill(
        &self,
        mc_version: &str,
        target_dir: &Path,
    ) -> Result<Option<ServerInstall>> {
        let url = format!(
            "{FILL_URL}/projects/{}/versions/{}/builds/latest",
            self.project, mc_version
        );

        let res = match self
            .client
            .get(&url)
            .header("Accept", "application/vnd.papermc.fill.v3+json")
            .send()
            .await
        {
            Ok(r) => r,
            Err(e) => {
                println!(
                    "⚠ Fill API non raggiungibile ({}): provo la v2 legacy...",
                    e
                );
                return Ok(None);
            }
        };

        if !res.status().is_success() {
            println!(
                "⚠ Fill API ha risposto {}: provo la v2 legacy...",
                res.status()
            );
            return Ok(None);
        }

        let build: FillBuild = match res.json().await {
            Ok(b) => b,
            Err(e) => {
                println!(
                    "⚠ Risposta Fill non riconosciuta ({}): provo la v2 legacy...",
                    e
                );
                return Ok(None);
            }
        };

        let download = match build.downloads.server_default {
            Some(d) => d,
            None => return Ok(None),
        };

        let jar_name = "server.jar";
        let target_path = target_dir.join(jar_name);

        let channel = build
            .channel
            .and_then(|c| {
                if c.is_string() {
                    c.as_str().map(|s| s.to_string())
                } else {
                    c.get("name")
                        .and_then(|n| n.as_str())
                        .map(|s| s.to_string())
                }
            })
            .unwrap_or_else(|| "sconosciuto".to_string());

        println!(
            "Scaricamento {} {} (Build {}, canale {})...",
            self.project, mc_version, build.id, channel
        );
        download_file_with_progress(
            &self.client,
            &download.url,
            &target_path,
            &format!("{} {} Fill", self.project, mc_version),
        )
        .await?;

        // Verifica SHA-256 se fornita
        if let Some(checksums) = download.checksums {
            if let Some(expected) = checksums.sha256 {
                verify_hash(&target_path, &expected, "sha256")?;
                println!("{}", "✓ Verifica SHA-256 superata.".green());
            }
        }

        Ok(Some(ServerInstall::plain_jar(jar_name)))
    }

    pub async fn download_latest_build(
        &self,
        mc_version: &str,
        target_dir: &Path,
    ) -> Result<ServerInstall> {
        // 1) Nuova Fill API
        if let Some(jar) = self.download_via_fill(mc_version, target_dir).await? {
            return Ok(jar);
        }

        // 2) Fallback: vecchia API v2
        self.download_latest_build_v2(mc_version, target_dir).await
    }

    async fn download_latest_build_v2(
        &self,
        mc_version: &str,
        target_dir: &Path,
    ) -> Result<ServerInstall> {
        let builds_url = format!(
            "{}/projects/{}/versions/{}",
            V2_URL, self.project, mc_version
        );

        let builds_resp: VersionBuildsResponse = self
            .client
            .get(&builds_url)
            .send()
            .await?
            .json()
            .await
            .with_context(|| {
                format!(
                    "Nessuna build PaperMC trovata per {} {}",
                    self.project, mc_version
                )
            })?;

        let latest_build = builds_resp
            .builds
            .last()
            .with_context(|| format!("Lista build vuota per {} {}", self.project, mc_version))?;

        let build_info_url = format!(
            "{}/projects/{}/versions/{}/builds/{}",
            V2_URL, self.project, mc_version, latest_build
        );

        let build_info: BuildInfoResponse = self
            .client
            .get(&build_info_url)
            .send()
            .await?
            .json()
            .await
            .context("Impossibile recuperare i dettagli della build")?;

        let file_name = build_info.downloads.application.name;
        let download_url = format!(
            "{}/projects/{}/versions/{}/builds/{}/downloads/{}",
            V2_URL, self.project, mc_version, latest_build, file_name
        );

        let jar_name = "server.jar";
        let target_path = target_dir.join(jar_name);

        println!(
            "Scaricamento {} {} (Build {}) [v2 legacy]...",
            self.project, mc_version, latest_build
        );
        download_file_with_progress(
            &self.client,
            &download_url,
            &target_path,
            &format!("{} {} Build {}", self.project, mc_version, latest_build),
        )
        .await?;

        // Anche il fallback v2 fornisce lo sha256: verifica come per la Fill API,
        // altrimenti un download corrotto diventerebbe un crash a runtime oscuro.
        if let Some(expected) = build_info.downloads.application.sha256 {
            verify_hash(&target_path, &expected, "sha256")?;
        }

        Ok(ServerInstall::plain_jar(jar_name))
    }
}
