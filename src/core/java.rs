use anyhow::{Context, Result};
use colored::*;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Debug, Clone)]
pub struct JavaInfo {
    pub path: PathBuf,
    pub major_version: u32,
    pub version_string: String,
}

pub fn get_recommended_java_version(mc_version: &str) -> u32 {
    let parts: Vec<&str> = mc_version.split('.').collect();
    if parts.len() >= 2 {
        if let Ok(minor) = parts[1].parse::<u32>() {
            if minor < 17 {
                return 8;
            } else if minor < 20 {
                return 17;
            } else if minor == 20 {
                // 1.20 - 1.20.4 use Java 17, 1.20.5+ use Java 21
                if parts.len() >= 3 {
                    if let Ok(patch) = parts[2].parse::<u32>() {
                        if patch >= 5 {
                            return 21;
                        }
                    }
                }
                return 17;
            } else {
                // 1.21+
                return 21;
            }
        }
    }
    21
}

pub fn detect_java(custom_path: Option<&str>) -> Result<JavaInfo> {
    let candidate_paths = if let Some(p) = custom_path {
        vec![PathBuf::from(p)]
    } else {
        find_java_candidates()
    };

    if candidate_paths.is_empty() {
        anyhow::bail!(
            "Nessun eseguibile Java trovato nel sistema! Installa un JDK (Java 17 o 21)."
        );
    }

    for path in &candidate_paths {
        if let Ok(info) = check_java_executable(path) {
            return Ok(info);
        }
    }

    anyhow::bail!(
        "Nessuna installazione valida di Java trovata tra i candidati: {:?}",
        candidate_paths
    );
}

/// Trova un eseguibile Java adeguato alla versione Minecraft richiesta.
///
/// Con un percorso custom esplicito si usa quello, segnalando solo un eventuale
/// mismatch. Altrimenti si scandiscono i candidati standard e si preferisce
/// quello con major version uguale a quella raccomandata per la versione MC;
/// in assenza si sceglie il candidato valido con major più vicino (tie-break:
/// il più recente) avvisando l'utente del mismatch.
pub fn detect_java_for_mc(custom_path: Option<&str>, mc_version: &str) -> Result<JavaInfo> {
    let recommended = get_recommended_java_version(mc_version);

    if let Some(p) = custom_path {
        let info = detect_java(Some(p))?;
        validate_java_compatibility(&info, mc_version);
        return Ok(info);
    }

    let candidates = find_java_candidates();
    if candidates.is_empty() {
        anyhow::bail!(
            "Nessun eseguibile Java trovato nel sistema! Installa un JDK (Java {} per MC {}).",
            recommended,
            mc_version
        );
    }

    let mut best: Option<JavaInfo> = None;
    for path in &candidates {
        match check_java_executable(path) {
            Ok(info) => {
                if info.major_version == recommended {
                    println!(
                        "{}",
                        format!(
                            "✓ Java {} ({}) selezionato per MC {} (richiesto Java {})",
                            info.major_version, info.version_string, mc_version, recommended
                        )
                        .green()
                    );
                    return Ok(info);
                }
                let best_delta = best
                    .as_ref()
                    .map(|b| b.major_version.abs_diff(recommended))
                    .unwrap_or(u32::MAX);
                let delta = info.major_version.abs_diff(recommended);
                // Tie-break: a parità di distanza vince il major più alto.
                let better = delta < best_delta
                    || (delta == best_delta
                        && best
                            .as_ref()
                            .map(|b| info.major_version > b.major_version)
                            .unwrap_or(false));
                if better {
                    best = Some(info);
                }
            }
            Err(_) => continue,
        }
    }

    match best {
        Some(info) => {
            println!(
                "{}",
                format!(
                    "⚠ Nessun Java {} trovato: uso Java {} ({}) per MC {}. Installa il JDK corretto per evitare problemi.",
                    recommended, info.major_version, info.version_string, mc_version
                )
                .yellow()
                .bold()
            );
            Ok(info)
        }
        None => anyhow::bail!(
            "Nessuna installazione valida di Java trovata tra i candidati: {:?}",
            candidates
        ),
    }
}

fn find_java_candidates() -> Vec<PathBuf> {
    let mut paths = Vec::new();

    // 1. Check JAVA_HOME environment variable
    if let Ok(java_home) = std::env::var("JAVA_HOME") {
        let home_path = PathBuf::from(java_home);
        #[cfg(target_os = "windows")]
        let exe = home_path.join("bin").join("java.exe");
        #[cfg(not(target_os = "windows"))]
        let exe = home_path.join("bin").join("java");

        if exe.exists() {
            paths.push(exe);
        }
    }

    // 2. Check standard 'java' in PATH
    #[cfg(target_os = "windows")]
    let default_name = "java.exe";
    #[cfg(not(target_os = "windows"))]
    let default_name = "java";

    paths.push(PathBuf::from(default_name));

    // 3. Common platform search paths
    #[cfg(target_os = "windows")]
    {
        for root in &[
            "C:\\Program Files\\Java",
            "C:\\Program Files\\Eclipse Adoptium",
            "C:\\Program Files\\Microsoft",
        ] {
            let root_path = Path::new(root);
            if let Ok(entries) = std::fs::read_dir(root_path) {
                for entry in entries.flatten() {
                    let exe = entry.path().join("bin").join("java.exe");
                    if exe.exists() {
                        paths.push(exe);
                    }
                }
            }
        }
    }

    #[cfg(target_os = "linux")]
    {
        let linux_jvm_dirs = ["/usr/lib/jvm", "/usr/java"];
        for dir in &linux_jvm_dirs {
            let root_path = Path::new(dir);
            if let Ok(entries) = std::fs::read_dir(root_path) {
                for entry in entries.flatten() {
                    let exe = entry.path().join("bin").join("java");
                    if exe.exists() {
                        paths.push(exe);
                    }
                }
            }
        }
    }

    #[cfg(target_os = "macos")]
    {
        let macos_jvm = "/Library/Java/JavaVirtualMachines";
        let root_path = Path::new(macos_jvm);
        if let Ok(entries) = std::fs::read_dir(root_path) {
            for entry in entries.flatten() {
                let exe = entry.path().join("Contents/Home/bin/java");
                if exe.exists() {
                    paths.push(exe);
                }
            }
        }
    }

    paths
}

pub fn check_java_executable(path: &Path) -> Result<JavaInfo> {
    let output = Command::new(path)
        .arg("-version")
        .output()
        .with_context(|| format!("Impossibile eseguire '{}'", path.display()))?;

    // java -version prints to stderr
    let output_str = String::from_utf8_lossy(&output.stderr).to_string()
        + &String::from_utf8_lossy(&output.stdout);

    let (major, ver_str) = parse_java_version(&output_str)?;

    Ok(JavaInfo {
        path: path.to_path_buf(),
        major_version: major,
        version_string: ver_str,
    })
}

fn parse_java_version(output: &str) -> Result<(u32, String)> {
    // Example lines:
    // openjdk version "21.0.2" 2024-01-16
    // java version "1.8.0_291"
    let re = regex::Regex::new(r#"(?:version|openjdk)\s+"?([0-9]+(?:\.[0-9]+)*)"#)?;
    if let Some(caps) = re.captures(output) {
        if let Some(ver_match) = caps.get(1) {
            let ver_str = ver_match.as_str();
            let major = if ver_str.starts_with("1.") {
                let parts: Vec<&str> = ver_str.split('.').collect();
                parts
                    .get(1)
                    .and_then(|p| p.parse::<u32>().ok())
                    .unwrap_or(8)
            } else {
                let parts: Vec<&str> = ver_str.split('.').collect();
                parts
                    .first()
                    .and_then(|p| p.parse::<u32>().ok())
                    .unwrap_or(21)
            };
            return Ok((major, ver_str.to_string()));
        }
    }

    Ok((21, "Sconosciuta (default 21)".to_string()))
}

pub fn validate_java_compatibility(java: &JavaInfo, mc_version: &str) {
    let recommended = get_recommended_java_version(mc_version);
    if java.major_version < recommended {
        println!(
            "{}",
            format!(
                "⚠️  ATTENZIONE: La versione Minecraft {} richiede Java {}, ma è stato rilevato Java {} ({}). Il server potrebbe non avviarsi!",
                mc_version, recommended, java.major_version, java.path.display()
            ).yellow().bold()
        );
    } else {
        println!(
            "{}",
            format!(
                "✓ Rilevato Java {} ({}) compatibile con MC {}",
                java.major_version, java.version_string, mc_version
            )
            .green()
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recommended_java_versions() {
        assert_eq!(get_recommended_java_version("1.16.5"), 8);
        assert_eq!(get_recommended_java_version("1.17.1"), 17);
        assert_eq!(get_recommended_java_version("1.20.1"), 17);
        assert_eq!(get_recommended_java_version("1.20.4"), 17);
        assert_eq!(get_recommended_java_version("1.20.5"), 21);
        assert_eq!(get_recommended_java_version("1.20.6"), 21);
        assert_eq!(get_recommended_java_version("1.21.1"), 21);
        assert_eq!(get_recommended_java_version("1.21.4"), 21);
        // Versione malformata → default prudente
        assert_eq!(get_recommended_java_version("banana"), 21);
    }

    #[test]
    fn parse_java_version_strings() {
        assert_eq!(
            parse_java_version("openjdk version \"21.0.2\" 2024-01-16").unwrap(),
            (21, "21.0.2".to_string())
        );
        assert_eq!(
            parse_java_version("java version \"17.0.10\" 2024-01-16 LTS").unwrap(),
            (17, "17.0.10".to_string())
        );
        // Vecchio schema 1.x (il suffisso _build viene ignorato, il major è corretto)
        assert_eq!(
            parse_java_version("java version \"1.8.0_291\"").unwrap(),
            (8, "1.8.0".to_string())
        );
    }

    #[test]
    fn parse_java_version_unknown_is_tolerated() {
        let (major, _) = parse_java_version("output non riconoscibile").unwrap();
        assert!(major > 0);
    }
}
