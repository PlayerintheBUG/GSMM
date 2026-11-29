use anyhow::Result;
use serde::Deserialize;
use std::path::Path;

use super::{download_file_with_progress, http_client, ServerInstall};

const PURPUR_API_URL: &str = "https://api.purpurmc.org/v2/purpur";

#[derive(Debug, Deserialize)]
struct PurpurVersionInfo {
    builds: PurpurBuilds,
}

#[derive(Debug, Deserialize)]
struct PurpurBuilds {
    latest: String,
}

/// Client per l'API ufficiale di PurpurMC (la Fill API di PaperMC non ospita Purpur).
pub struct PurpurClient {
    client: reqwest::Client,
}

impl PurpurClient {
    pub fn new() -> Self {
        Self {
            client: http_client(),
        }
    }

    pub async fn get_latest_build(&self, mc_version: &str) -> Result<String> {
        let url = format!("{}/{}/{}", PURPUR_API_URL, mc_version, "latest");
        let info: PurpurVersionInfo =
            self.client
                .get(&url)
                .send()
                .await?
                .json()
                .await
                .map_err(|e| {
                    anyhow::anyhow!(
                        "Versione Purpur '{}' non trovata o API non raggiungibile: {}",
                        mc_version,
                        e
                    )
                })?;
        Ok(info.builds.latest)
    }

    pub async fn download_latest_build(
        &self,
        mc_version: &str,
        target_dir: &Path,
    ) -> Result<ServerInstall> {
        let build = self.get_latest_build(mc_version).await?;
        let download_url = format!("{}/{}/{}/download", PURPUR_API_URL, mc_version, build);

        let jar_name = "server.jar";
        let target_path = target_dir.join(jar_name);

        println!("Scaricamento Purpur {} (Build {})...", mc_version, build);
        download_file_with_progress(
            &self.client,
            &download_url,
            &target_path,
            &format!("Purpur {} Build {}", mc_version, build),
        )
        .await?;

        Ok(ServerInstall::plain_jar(jar_name))
    }
}
