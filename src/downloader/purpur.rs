use anyhow::Result;
use colored::Colorize;
use std::path::Path;

use super::{download_file_with_progress, http_client, ServerInstall};

const PURPUR_API_URL: &str = "https://api.purpurmc.org/v2/purpur";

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

    /// Ultima build per la versione: (numero build, md5 se fornito).
    ///
    /// `/v2/purpur/{versione}/latest` restituisce i dettagli della build
    /// (`build`, `md5`, `result`); per robustezza si accetta anche la forma di
    /// `/v2/purpur/{versione}` (`builds.latest`).
    pub async fn get_latest_build(&self, mc_version: &str) -> Result<(String, Option<String>)> {
        let url = format!("{}/{}/latest", PURPUR_API_URL, mc_version);
        let res = self
            .client
            .get(&url)
            .send()
            .await
            .map_err(|e| anyhow::anyhow!("API Purpur non raggiungibile ({}): {}", url, e))?;
        if !res.status().is_success() {
            anyhow::bail!(
                "Versione Purpur '{}' non trovata (HTTP {})",
                mc_version,
                res.status()
            );
        }
        let info: serde_json::Value = res
            .json()
            .await
            .map_err(|e| anyhow::anyhow!("Risposta API Purpur non riconosciuta: {}", e))?;
        parse_latest(&info).ok_or_else(|| {
            anyhow::anyhow!(
                "Risposta API Purpur senza numero di build per '{}'",
                mc_version
            )
        })
    }

    pub async fn download_latest_build(
        &self,
        mc_version: &str,
        target_dir: &Path,
    ) -> Result<ServerInstall> {
        let (build, md5) = self.get_latest_build(mc_version).await?;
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

        match md5 {
            Some(expected) if expected.len() == 32 => {
                super::verify_hash(&target_path, &expected, "md5")?;
                println!("{}", "✓ Verifica MD5 superata.".green());
            }
            _ => {
                if !super::looks_like_jar(&target_path) {
                    let _ = std::fs::remove_file(&target_path);
                    anyhow::bail!("Il file scaricato da Purpur non è un jar valido.");
                }
            }
        }

        Ok(ServerInstall::plain_jar(jar_name))
    }
}

fn parse_latest(info: &serde_json::Value) -> Option<(String, Option<String>)> {
    let as_string = |v: &serde_json::Value| -> Option<String> {
        v.as_str()
            .map(str::to_string)
            .or_else(|| v.as_u64().map(|n| n.to_string()))
    };
    let build = info
        .get("build")
        .and_then(as_string)
        .or_else(|| info.get("builds")?.get("latest").and_then(as_string))?;
    let md5 = info.get("md5").and_then(|m| m.as_str()).map(str::to_string);
    Some((build, md5))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_both_response_shapes() {
        let a = serde_json::json!({"build":"2400","md5":"0123456789abcdef0123456789abcdef","result":"SUCCESS"});
        assert_eq!(
            parse_latest(&a),
            Some((
                "2400".into(),
                Some("0123456789abcdef0123456789abcdef".into())
            ))
        );
        let b = serde_json::json!({"builds":{"latest":"2399","all":["2398","2399"]}});
        assert_eq!(parse_latest(&b), Some(("2399".into(), None)));
        assert_eq!(parse_latest(&serde_json::json!({})), None);
    }
}
