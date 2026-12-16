//! Parsing e confronto delle versioni di Minecraft.
//!
//! Mojang usa due schemi:
//! - legacy `1.X[.Y]` (fino a 1.21.11, dicembre 2025);
//! - `ANNO.DROP[.PATCH]` da 26.1 in poi (es. 26.1, 26.1.2, 26.4).
//!
//! Snapshot, pre-release e release candidate dei due schemi hanno un suffisso
//! (`26.1-snapshot-1`, `26.1-pre-1`, `1.21.5-rc-1`): viene conservato in `suffix`
//! e una versione con suffisso viene ordinata PRIMA della release corrispondente.

use std::cmp::Ordering;

/// Versione di Minecraft analizzata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McVersion {
    /// 1 per lo schema legacy, l'anno (26, 27, ...) per quello nuovo.
    pub major: u32,
    /// Minor legacy (es. 21 in 1.21.4) oppure il "drop" (es. 4 in 26.4).
    pub minor: u32,
    /// Patch/hotfix (0 se assente).
    pub patch: u32,
    /// Suffisso di pre-release (`snapshot-1`, `pre-2`, `rc-1`), se presente.
    pub suffix: Option<String>,
}

/// Default usato quando non si può interrogare il manifest Mojang.
pub const FALLBACK_MC_VERSION: &str = "26.4";

impl McVersion {
    /// Analizza una stringa di versione. Restituisce `None` per formati non
    /// riconosciuti (es. i vecchi snapshot settimanali `24w14a`).
    pub fn parse(s: &str) -> Option<Self> {
        let s = s.trim();
        let (core, suffix) = match s.split_once('-') {
            Some((c, rest)) => (c, Some(rest.to_string())),
            None => (s, None),
        };
        let parts: Vec<u32> = core
            .split('.')
            .map(|p| p.parse::<u32>().ok())
            .collect::<Option<Vec<_>>>()?;
        match parts.as_slice() {
            [major, minor] => Some(Self {
                major: *major,
                minor: *minor,
                patch: 0,
                suffix,
            }),
            [major, minor, patch] => Some(Self {
                major: *major,
                minor: *minor,
                patch: *patch,
                suffix,
            }),
            _ => None,
        }
    }

    /// true per le versioni con lo schema ANNO.DROP (26.1+).
    pub fn is_year_based(&self) -> bool {
        self.major >= 26
    }

    /// Versione di Java richiesta dal server ufficiale.
    pub fn required_java(&self) -> u32 {
        if self.is_year_based() {
            // 26.1+ richiede Java 25
            return 25;
        }
        if self.major != 1 {
            return 25;
        }
        match self.minor {
            0..=16 => 8,
            17..=19 => 17,
            20 if self.patch < 5 => 17,
            _ => 21,
        }
    }
}

impl PartialOrd for McVersion {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for McVersion {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(|| match (&self.suffix, &other.suffix) {
                (None, None) => Ordering::Equal,
                // La release viene DOPO le sue pre-release
                (None, Some(_)) => Ordering::Greater,
                (Some(_), None) => Ordering::Less,
                (Some(a), Some(b)) => a.cmp(b),
            })
    }
}

/// Confronta due stringhe di versione; `None` se una delle due non è analizzabile.
pub fn compare(a: &str, b: &str) -> Option<Ordering> {
    Some(McVersion::parse(a)?.cmp(&McVersion::parse(b)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_legacy_and_year_based() {
        let v = McVersion::parse("1.21.4").unwrap();
        assert_eq!((v.major, v.minor, v.patch), (1, 21, 4));
        assert!(!v.is_year_based());

        let v = McVersion::parse("26.1").unwrap();
        assert_eq!((v.major, v.minor, v.patch), (26, 1, 0));
        assert!(v.is_year_based());

        let v = McVersion::parse("26.1-snapshot-1").unwrap();
        assert_eq!(v.suffix.as_deref(), Some("snapshot-1"));

        assert!(McVersion::parse("24w14a").is_none());
        assert!(McVersion::parse("banana").is_none());
    }

    #[test]
    fn ordering_across_schemes() {
        assert_eq!(compare("1.21.11", "26.1"), Some(Ordering::Less));
        assert_eq!(compare("26.4", "26.1.2"), Some(Ordering::Greater));
        assert_eq!(compare("26.1-rc-1", "26.1"), Some(Ordering::Less));
        assert_eq!(compare("1.20.6", "1.20.6"), Some(Ordering::Equal));
        assert_eq!(compare("1.21", "1.21.1"), Some(Ordering::Less));
    }

    #[test]
    fn required_java() {
        let j = |s: &str| McVersion::parse(s).unwrap().required_java();
        assert_eq!(j("1.16.5"), 8);
        assert_eq!(j("1.17.1"), 17);
        assert_eq!(j("1.20.4"), 17);
        assert_eq!(j("1.20.5"), 21);
        assert_eq!(j("1.21.11"), 21);
        assert_eq!(j("26.1"), 25);
        assert_eq!(j("26.4"), 25);
        assert_eq!(j("26.1-snapshot-1"), 25);
    }
}
