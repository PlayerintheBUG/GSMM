//! Client RCON minimale (protocollo Source RCON usato da Minecraft).
//!
//! Serve a parlare con un server avviato da UN ALTRO processo GSMM (daemon,
//! servizio, altra sessione SSH): arresto pulito anche su Windows, dove non
//! esiste SIGTERM, e `save-off`/`save-all flush` per backup consistenti.

use anyhow::{Context, Result};
use std::path::Path;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const TYPE_AUTH: i32 = 3;
const TYPE_COMMAND: i32 = 2;
const DEFAULT_RCON_PORT: u16 = 25575;
const IO_TIMEOUT: Duration = Duration::from_secs(10);

/// Parametri RCON letti da server.properties.
#[derive(Debug, Clone, PartialEq)]
pub struct RconSettings {
    pub port: u16,
    pub password: String,
}

impl RconSettings {
    /// Legge server.properties: `None` se RCON è disattivato o senza password.
    pub fn from_server_dir(dir: &Path) -> Option<Self> {
        let props = crate::core::config::read_properties(dir).ok()?;
        let enabled = props
            .get("enable-rcon")
            .map(|v| v.trim().eq_ignore_ascii_case("true"))
            .unwrap_or(false);
        let password = props.get("rcon.password").cloned().unwrap_or_default();
        if !enabled || password.trim().is_empty() {
            return None;
        }
        let port = props
            .get("rcon.port")
            .and_then(|p| p.trim().parse().ok())
            .unwrap_or(DEFAULT_RCON_PORT);
        Some(Self { port, password })
    }
}

pub struct RconClient {
    stream: TcpStream,
    next_id: i32,
}

impl RconClient {
    /// Connessione su 127.0.0.1 e autenticazione.
    pub async fn connect(settings: &RconSettings) -> Result<Self> {
        let addr = format!("127.0.0.1:{}", settings.port);
        let stream = tokio::time::timeout(IO_TIMEOUT, TcpStream::connect(&addr))
            .await
            .with_context(|| format!("Timeout di connessione RCON a {}", addr))?
            .with_context(|| format!("Connessione RCON a {} fallita", addr))?;
        let mut client = Self { stream, next_id: 1 };
        let id = client.send_packet(TYPE_AUTH, &settings.password).await?;
        // Il server risponde con id = -1 se la password è errata.
        let (resp_id, _, _) = client.read_packet().await?;
        if resp_id == -1 || resp_id != id {
            anyhow::bail!("Autenticazione RCON rifiutata: controlla rcon.password");
        }
        Ok(client)
    }

    /// Esegue un comando e restituisce la risposta testuale.
    pub async fn command(&mut self, cmd: &str) -> Result<String> {
        let id = self.send_packet(TYPE_COMMAND, cmd).await?;
        loop {
            let (resp_id, _, body) = self.read_packet().await?;
            if resp_id == id {
                return Ok(body);
            }
        }
    }

    async fn send_packet(&mut self, kind: i32, body: &str) -> Result<i32> {
        let id = self.next_id;
        self.next_id += 1;
        let payload = encode_packet(id, kind, body);
        tokio::time::timeout(IO_TIMEOUT, self.stream.write_all(&payload))
            .await
            .context("Timeout di scrittura RCON")??;
        Ok(id)
    }

    async fn read_packet(&mut self) -> Result<(i32, i32, String)> {
        let mut len_buf = [0u8; 4];
        tokio::time::timeout(IO_TIMEOUT, self.stream.read_exact(&mut len_buf))
            .await
            .context("Timeout di lettura RCON")??;
        let len = i32::from_le_bytes(len_buf);
        if !(10..=1_048_576).contains(&len) {
            anyhow::bail!("Pacchetto RCON non valido (lunghezza {})", len);
        }
        let mut buf = vec![0u8; len as usize];
        tokio::time::timeout(IO_TIMEOUT, self.stream.read_exact(&mut buf))
            .await
            .context("Timeout di lettura RCON")??;
        decode_packet_body(&buf)
    }
}

/// Esegue un singolo comando via RCON sul server nella directory data.
pub async fn exec(dir: &Path, cmd: &str) -> Result<String> {
    let settings = RconSettings::from_server_dir(dir).with_context(|| {
        "RCON non attivo in server.properties (usa 'gsmm rcon enable' e riavvia il server)"
    })?;
    let mut client = RconClient::connect(&settings).await?;
    client.command(cmd).await
}

/// Genera una password RCON casuale (32 caratteri esadecimali).
pub fn random_password() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

fn encode_packet(id: i32, kind: i32, body: &str) -> Vec<u8> {
    let body = body.as_bytes();
    let len = (4 + 4 + body.len() + 2) as i32;
    let mut out = Vec::with_capacity(len as usize + 4);
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(&id.to_le_bytes());
    out.extend_from_slice(&kind.to_le_bytes());
    out.extend_from_slice(body);
    out.extend_from_slice(&[0, 0]);
    out
}

fn decode_packet_body(buf: &[u8]) -> Result<(i32, i32, String)> {
    if buf.len() < 10 {
        anyhow::bail!("Pacchetto RCON troppo corto");
    }
    let id = i32::from_le_bytes(buf[0..4].try_into().unwrap());
    let kind = i32::from_le_bytes(buf[4..8].try_into().unwrap());
    let body = &buf[8..buf.len() - 2];
    Ok((id, kind, String::from_utf8_lossy(body).to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    #[test]
    fn packet_roundtrip() {
        let p = encode_packet(7, TYPE_COMMAND, "list");
        let len = i32::from_le_bytes(p[0..4].try_into().unwrap()) as usize;
        assert_eq!(len, p.len() - 4);
        let (id, kind, body) = decode_packet_body(&p[4..]).unwrap();
        assert_eq!((id, kind, body.as_str()), (7, TYPE_COMMAND, "list"));
    }

    /// Server RCON finto: accetta la password "pw" e risponde "ok:<comando>".
    async fn fake_server() -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            loop {
                let mut len_buf = [0u8; 4];
                if sock.read_exact(&mut len_buf).await.is_err() {
                    return;
                }
                let len = i32::from_le_bytes(len_buf) as usize;
                let mut buf = vec![0u8; len];
                sock.read_exact(&mut buf).await.unwrap();
                let (id, kind, body) = decode_packet_body(&buf).unwrap();
                let reply = if kind == TYPE_AUTH {
                    let rid = if body == "pw" { id } else { -1 };
                    encode_packet(rid, 2, "")
                } else {
                    encode_packet(id, 0, &format!("ok:{body}"))
                };
                sock.write_all(&reply).await.unwrap();
            }
        });
        port
    }

    #[tokio::test]
    async fn auth_and_command() {
        let port = fake_server().await;
        let settings = RconSettings {
            port,
            password: "pw".into(),
        };
        let mut c = RconClient::connect(&settings).await.unwrap();
        assert_eq!(
            c.command("save-all flush").await.unwrap(),
            "ok:save-all flush"
        );
    }

    #[tokio::test]
    async fn wrong_password_is_rejected() {
        let port = fake_server().await;
        let settings = RconSettings {
            port,
            password: "sbagliata".into(),
        };
        assert!(RconClient::connect(&settings).await.is_err());
    }

    #[test]
    fn settings_from_properties() {
        let dir = std::env::temp_dir().join(format!("gsmm-rcon-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("server.properties"),
            "enable-rcon=true\nrcon.port=25580\nrcon.password=abc\n",
        )
        .unwrap();
        assert_eq!(
            RconSettings::from_server_dir(&dir),
            Some(RconSettings {
                port: 25580,
                password: "abc".into()
            })
        );
        std::fs::write(
            dir.join("server.properties"),
            "enable-rcon=false\nrcon.password=abc\n",
        )
        .unwrap();
        assert_eq!(RconSettings::from_server_dir(&dir), None);
        std::fs::remove_dir_all(&dir).ok();
    }
}
