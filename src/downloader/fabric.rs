use anyhow::{Context, Result};
use reqwest::Client;
use serde::Deserialize;
use std::path::Path;

use super::{download_file_with_progress, http_client, ServerInstall};

const FABRIC_META_URL: &str = "https://meta.fabricmc.net/v2";

#[derive(Debug, Deserialize)]
#[allow(dead_code)]
pub struct FabricGameVersion {
    pub version: String,
    pub stable: bool,
}

#[derive(Debug, Deserialize, Clone)]
pub struct FabricLoaderVersion {
    pub version: String,
    pub stable: bool,
}

#[derive(Debug, Deserialize, Clone)]
pub struct FabricInstallerVersion {
    pub version: String,
    pub stable: bool,
}

pub struct FabricClient {
    client: Client,
}

impl FabricClient {
    pub fn new() -> Self {
        Self {
            client: http_client(),
        }
    }

    #[allow(dead_code)]
    pub async fn get_game_versions(&self) -> Result<Vec<String>> {
        let url = format!("{}/versions/game", FABRIC_META_URL);
        let list: Vec<FabricGameVersion> = self
            .client
            .get(&url)
            .send()
            .await?
            .json()
            .await
            .context("Impossibile recuperare versioni Minecraft da Fabric Meta")?;

        let versions = list
            .into_iter()
            .filter(|v| v.stable)
            .map(|v| v.version)
            .collect();
        Ok(versions)
    }

    #[allow(dead_code)]
    pub async fn get_latest_loader_version(&self) -> Result<String> {
        let url = format!("{}/versions/loader", FABRIC_META_URL);
        let list: Vec<FabricLoaderVersion> = self
            .client
            .get(&url)
            .send()
            .await?
            .json()
            .await
            .context("Impossibile recuperare versioni Loader da Fabric Meta")?;

        let latest = list
            .iter()
            .find(|l| l.stable)
            .or_else(|| list.first())
            .with_context(|| "Nessuna versione loader Fabric disponibile")?;

        Ok(latest.version.clone())
    }

    pub async fn get_latest_installer_version(&self) -> Result<String> {
        let url = format!("{}/versions/installer", FABRIC_META_URL);
        let list: Vec<FabricInstallerVersion> = self
            .client
            .get(&url)
            .send()
            .await?
            .json()
            .await
            .context("Impossibile recuperare versioni Installer da Fabric Meta")?;

        let latest = list
            .iter()
            .find(|i| i.stable)
            .or_else(|| list.first())
            .with_context(|| "Nessuna versione installer Fabric disponibile")?;

        Ok(latest.version.clone())
    }

    /// Ultimo loader stabile COMPATIBILE con la versione MC richiesta
    /// (`/versions/loader/{game}` elenca solo i loader che la supportano).
    pub async fn get_loader_for_game(&self, mc_version: &str) -> Result<String> {
        #[derive(Deserialize)]
        struct Entry {
            loader: FabricLoaderVersion,
        }
        let url = format!("{}/versions/loader/{}", FABRIC_META_URL, mc_version);
        let res = self.client.get(&url).send().await?;
        if !res.status().is_success() {
            anyhow::bail!("Fabric Meta ha risposto {} per {}", res.status(), url);
        }
        let list: Vec<Entry> = res
            .json()
            .await
            .context("Impossibile leggere i loader Fabric per questa versione")?;
        list.iter()
            .find(|e| e.loader.stable)
            .or_else(|| list.first())
            .map(|e| e.loader.version.clone())
            .with_context(|| format!("Fabric non supporta (ancora) Minecraft {}", mc_version))
    }

    pub async fn download_server(
        &self,
        mc_version: &str,
        target_dir: &Path,
    ) -> Result<ServerInstall> {
        let loader_version = self.get_loader_for_game(mc_version).await?;
        let installer_version = self.get_latest_installer_version().await?;

        let download_url = format!(
            "{}/versions/loader/{}/{}/{}/server/jar",
            FABRIC_META_URL, mc_version, loader_version, installer_version
        );

        let jar_name = "server.jar";
        let target_path = target_dir.join(jar_name);

        println!(
            "Scaricamento Fabric Server {} (Loader {}, Installer {})...",
            mc_version, loader_version, installer_version
        );
        download_file_with_progress(
            &self.client,
            &download_url,
            &target_path,
            &format!("Fabric Server {}", mc_version),
        )
        .await?;

        // Fabric Meta non pubblica hash: almeno verifica che sia un jar e non
        // una pagina di errore salvata come server.jar.
        if !super::looks_like_jar(&target_path) {
            let _ = std::fs::remove_file(&target_path);
            anyhow::bail!("Il file scaricato da Fabric Meta non è un jar valido.");
        }

        Ok(ServerInstall::plain_jar(jar_name))
    }
}
