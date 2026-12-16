use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerStats {
    pub running: bool,
    pub pid: Option<u32>,
    pub cpu_percent: f32,
    pub memory_mb: u64,
    pub memory_limit_mb: Option<u32>,
    pub memory_percent: Option<f32>,
    pub uptime_seconds: u64,
}

impl ServerStats {
    pub fn offline(memory_limit_mb: Option<u32>) -> Self {
        Self {
            running: false,
            pid: None,
            cpu_percent: 0.0,
            memory_mb: 0,
            memory_limit_mb,
            memory_percent: None,
            uptime_seconds: 0,
        }
    }

    pub fn format_uptime(&self) -> String {
        let s = self.uptime_seconds;
        if s < 60 {
            format!("{}s", s)
        } else if s < 3600 {
            format!("{}m {}s", s / 60, s % 60)
        } else {
            format!("{}h {}m", s / 3600, (s % 3600) / 60)
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct ProcessMetrics {
    pub memory_rss_mb: u64,
    pub cpu_percent: f32,
}

/// Campione per il calcolo della CPU % su Linux (altrove la calcola sysinfo).
#[derive(Debug, Clone)]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub struct CpuSample {
    pub timestamp: std::time::Instant,
    pub total_ticks: u64,
}

/// Punto campionato nella serie storica delle metriche (Web UI / API).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MetricsSample {
    pub ts: u64,
    pub cpu_percent: f32,
    pub memory_mb: u64,
}

// ─── Implementazione Linux (lettura diretta ultraleggera da /proc) ────────────
#[cfg(target_os = "linux")]
fn read_linux_memory_rss(pid: u32) -> u64 {
    let path = format!("/proc/{}/status", pid);
    if let Ok(content) = std::fs::read_to_string(path) {
        for line in content.lines() {
            if line.starts_with("VmRSS:") {
                let parts: Vec<&str> = line.split_whitespace().collect();
                if parts.len() >= 2 {
                    if let Ok(kb) = parts[1].parse::<u64>() {
                        return kb / 1024;
                    }
                }
            }
        }
    }
    0
}

#[cfg(target_os = "linux")]
fn read_linux_cpu_ticks(pid: u32) -> Option<u64> {
    let path = format!("/proc/{}/stat", pid);
    let content = std::fs::read_to_string(path).ok()?;
    // Il nome del processo è racchiuso tra parentesi: es. 1234 (java) S ...
    let r_paren = content.rfind(')')?;
    let rest = &content[r_paren + 1..];
    let fields: Vec<&str> = rest.split_whitespace().collect();
    // Campi relativi dopo ')':
    // campo 14 (utime) -> indice 11
    // campo 15 (stime) -> indice 12
    if fields.len() > 12 {
        let utime = fields[11].parse::<u64>().ok()?;
        let stime = fields[12].parse::<u64>().ok()?;
        Some(utime + stime)
    } else {
        None
    }
}

#[cfg(target_os = "linux")]
pub fn read_process_metrics(pid: u32, last_sample: &mut Option<CpuSample>) -> ProcessMetrics {
    let memory_rss_mb = read_linux_memory_rss(pid);
    let current_ticks = read_linux_cpu_ticks(pid);

    let mut cpu_percent = 0.0;
    let now = std::time::Instant::now();

    if let Some(ticks) = current_ticks {
        if let Some(prev) = last_sample {
            let elapsed_sec = now.duration_since(prev.timestamp).as_secs_f32();
            if elapsed_sec > 0.05 && ticks >= prev.total_ticks {
                let delta_ticks = (ticks - prev.total_ticks) as f32;
                // Standard CLK_TCK su Linux è 100 ticks al secondo
                let clk_tck = 100.0;
                let cpu_time_sec = delta_ticks / clk_tck;
                cpu_percent = (cpu_time_sec / elapsed_sec) * 100.0;
                if cpu_percent < 0.0 {
                    cpu_percent = 0.0;
                }
            }
        }
        *last_sample = Some(CpuSample {
            timestamp: now,
            total_ticks: ticks,
        });
    }

    ProcessMetrics {
        memory_rss_mb,
        cpu_percent: (cpu_percent * 10.0).round() / 10.0,
    }
}

/// Verifica se un PID esiste (usata dal lock file anti doppio-avvio).
pub fn process_alive(pid: u32) -> bool {
    #[cfg(target_os = "linux")]
    {
        std::path::Path::new(&format!("/proc/{}", pid)).exists()
    }

    #[cfg(not(target_os = "linux"))]
    {
        use sysinfo::{Pid, ProcessesToUpdate, System};
        static SYS: std::sync::Mutex<Option<System>> = std::sync::Mutex::new(None);
        let mut guard = SYS.lock().unwrap_or_else(|e| e.into_inner());
        let sys = guard.get_or_insert_with(System::new);
        sys.refresh_processes(ProcessesToUpdate::Some(&[Pid::from_u32(pid)]), true);
        sys.process(Pid::from_u32(pid)).is_some()
    }
}

/// Verifica se il processo con quel PID è una JVM. Usata insieme a `process_alive`
/// dal lock file: un PID riciclato da un processo qualunque non deve più essere
/// considerato un server attivo, e 'gsmm stop' non deve SIGTERM-are processi a caso.
pub fn pid_is_java(pid: u32) -> bool {
    #[cfg(target_os = "linux")]
    {
        // /proc/<pid>/cmdline è NUL-separated: controlla il basename di ogni argomento.
        match std::fs::read(format!("/proc/{}/cmdline", pid)) {
            Ok(raw) => {
                let args = raw.split(|b| *b == 0).filter(|a| !a.is_empty());
                for arg in args {
                    let path = String::from_utf8_lossy(arg);
                    let base = std::path::Path::new(&*path)
                        .file_name()
                        .map(|s| s.to_string_lossy().to_lowercase())
                        .unwrap_or_default();
                    if base == "java" || base.starts_with("java") {
                        return true;
                    }
                }
                // Processo vivo ma cmdline vuota = zombie/kernel thread: non è Java.
                false
            }
            // Permesso negato / processo sparito nel frattempo: conservativo,
            // trattiamolo come Java per non rubare il lock di un server altrui.
            Err(_) => true,
        }
    }

    #[cfg(not(target_os = "linux"))]
    {
        use sysinfo::{Pid, ProcessesToUpdate, System};
        static SYS: std::sync::Mutex<Option<System>> = std::sync::Mutex::new(None);
        let mut guard = SYS.lock().unwrap_or_else(|e| e.into_inner());
        let sys = guard.get_or_insert_with(System::new);
        sys.refresh_processes(ProcessesToUpdate::Some(&[Pid::from_u32(pid)]), true);
        sys.process(Pid::from_u32(pid))
            .map(|p| {
                p.name()
                    .to_string_lossy()
                    .to_lowercase()
                    .starts_with("java")
            })
            .unwrap_or(false)
    }
}

// ─── Fallback per sistemi non-Linux (Windows, macOS) via sysinfo ──────────────
#[cfg(not(target_os = "linux"))]
pub fn read_process_metrics(pid: u32, _last_sample: &mut Option<CpuSample>) -> ProcessMetrics {
    use sysinfo::{Pid, ProcessesToUpdate, System};

    static SYS: std::sync::Mutex<Option<System>> = std::sync::Mutex::new(None);
    let mut guard = SYS.lock().unwrap_or_else(|e| e.into_inner());
    let sys = guard.get_or_insert_with(System::new);
    sys.refresh_processes(ProcessesToUpdate::Some(&[Pid::from_u32(pid)]), true);

    match sys.process(Pid::from_u32(pid)) {
        Some(process) => {
            // sysinfo calcola la CPU % come delta rispetto al refresh precedente
            let cpu = process.cpu_usage();
            let mem_mb = process.memory() / 1024 / 1024;
            ProcessMetrics {
                memory_rss_mb: mem_mb,
                cpu_percent: (cpu * 10.0).round() / 10.0,
            }
        }
        None => ProcessMetrics::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offline_stats() {
        let s = ServerStats::offline(Some(4096));
        assert!(!s.running);
        assert_eq!(s.pid, None);
        assert_eq!(s.memory_limit_mb, Some(4096));
        assert_eq!(s.format_uptime(), "0s");
    }

    #[test]
    fn uptime_formatting() {
        let mut s = ServerStats::offline(None);
        s.uptime_seconds = 45;
        assert_eq!(s.format_uptime(), "45s");
        s.uptime_seconds = 125;
        assert_eq!(s.format_uptime(), "2m 5s");
        s.uptime_seconds = 7265;
        assert_eq!(s.format_uptime(), "2h 1m");
    }

    #[test]
    fn own_process_is_alive() {
        assert!(process_alive(std::process::id()));
    }
}
