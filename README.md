# ⛏️ GSMM

**GSMM** è un gestore di server Minecraft **ultra-leggero**, modulare e multipiattaforma (Linux, Windows, macOS) scritto in **Rust**.

Progettato per garantire il **minimo consumo di risorse** (~10 MB di RAM, 0% CPU in idle), include un **pannello nel terminale (TUI)** che si apre come un'app, una potente **CLI** (ideale per ambienti headless e VPS) e una **Web UI moderna embedded**, tutto in un unico binario autonomo.

> **Versione attuale: v1.3.0** — loader supportati: Vanilla, Paper, Purpur, Fabric, Forge, NeoForge.
> Supporta sia le versioni legacy `1.X.Y` sia il nuovo schema `ANNO.DROP` di Mojang (26.1, 26.4, ...): per 26.x serve **Java 25**.
>
> 📖 **Vuoi capire come funziona dentro?** Leggi la [guida completa al progetto](docs/GUIDA_PROGETTO.md): architettura, logica di ogni scelta e documentazione del codice modulo per modulo.

---

## 🚀 Caratteristiche Principali

* **Multi-Server Globale**:
  * Registro centralizzato (`~/.config/gsmm/registry.json`) per gestire più server contemporaneamente.
  * Selezione e controllo simultaneo di più istanze dalla stessa Web UI o tramite CLI.
* **Monitor Risorse Integrato (Ultra-Leggero)**:
  * Monitoraggio in tempo reale di **CPU %**, **RAM fisica reale (RSS)** rispetto al limite configurato, e **Uptime**.
  * Lettura diretta a bassissimo overhead via `/proc` su Linux con fallback compatibile per altri sistemi operativi.
  * Visualizzazione in console live e con mini-barre dinamiche nella Web UI.
* **Download & Setup Automatico in 1-Click**:
  * **Vanilla**: Mojang Version Manifest (`piston-meta`) con verifica SHA-1.
  * **Paper**: PaperMC Fill API v3 (solo build STABLE quando disponibili) con verifica SHA-256.
  * **Purpur**: API ufficiale PurpurMC (`api.purpurmc.org/v2`) con verifica MD5.
  * **Fabric**: Fabric Meta API, con il loader stabile compatibile con la versione scelta.
  * **Forge / NeoForge**: installer headless con launcher moderno (`@unix_args.txt` / `@windows_args.txt`) per MC 1.17+.
* **Integrazione Modrinth (API v2)**:
  * Ricerca e download di **mod** (Fabric/Forge/NeoForge → `mods/`) e **plugin** (Paper/Purpur → `plugins/`) da terminale o browser.
  * Risoluzione automatica di versione, loader e **dipendenze richieste** (es. *Fabric API*), verifica SHA-512 e rimozione della versione precedente della stessa mod.
  * **Aggiornamento di mod e plugin** con `gsmm mod update` o dal pulsante "Aggiorna mod" nella Web UI: scarica tutto e verifica gli hash prima di scambiare i file, e conserva i vecchi jar in `backups/mods_<data>/` (ultime 5 copie).
  * Quando cambi versione di Minecraft o loader, mod e plugin vengono portati alla versione giusta insieme al server.
* **Daemon, Auto-Restart & Notifiche**:
  * `gsmm start --daemon` esegue il server come supervisore: log su stdout, arresto graceful con SIGTERM/SIGINT.
  * **Auto-restart** configurabile in caso di crash del processo Java (max 3 tentativi, 5s di distanza); un arresto volontario (`stop` da console, exit code 0) non riavvia.
  * **Webhook Discord** opzionale per notifiche di avvio, arresto e crash.
  * Integrazione **systemd / launchd / Task Scheduler** pronta all'uso (`gsmm service install`).
* **Sicurezza & Web UI Protetta**:
  * Token di autenticazione generato ad ogni avvio della Web UI (valido finché resta aperta) e mostrato nel terminale.
  * Per default ascolta solo su `127.0.0.1`: per usarla dalla LAN avvia `gsmm web --host 0.0.0.0` (traffico HTTP in chiaro: solo su reti fidate).
  * Blocco a **dispositivo singolo** (1 sola sessione attiva per volta via IP, con scadenza dopo 1 ora di inattività).
  * WebSocket autenticato (il token viene inviato nel primo messaggio, mai nell'URL).
  * Gestione completa da interfaccia: console live WebSocket, mod, diagnostica e impostazioni.
* **Metriche & Storico**:
  * **Dashboard storico** nella Web UI: grafico CPU/RAM degli ultimi minuti (`/api/stats/history`) disegnato su canvas.
* **Diagnostica Rete & Port Forwarding**:
  * Rilevamento istantaneo dell'IP locale (LAN) e dell'IP pubblico (WAN).
  * Verifica dello stato di ascolto locale della porta e istruzioni per il port forwarding.
* **Backup & Ripristino**:
  * Backup compressi `.tar.gz` del mondo (rispettando `level-name`), di `plugins/`, `config/` e dei file di whitelist/op/ban.
  * `save-off` + `save-all flush` con attesa della conferma, anche se il server gira in un altro processo (via RCON).
  * Ripristino "a scambio": il mondo attuale viene sostituito, non mescolato, e rimesso a posto se l'estrazione fallisce.
  * **Retention configurabile** e comandi `backup list` / `backup restore` con conferma interattiva.
* **Upgrade Senza Perdita Dati**:
  * Aggiorna la versione di Minecraft o cambia loader mantenendo il mondo intatto.
  * Blocca i downgrade (Minecraft non li supporta) salvo `--allow-downgrade`.
* **RCON integrato**:
  * I nuovi server hanno RCON attivo con password casuale (porta = porta di gioco + 10, da NON aprire sul router).
  * Serve a GSMM per arrestare e salvare un server avviato da un altro processo, anche su Windows.

---

## 📦 Installazione e Compilazione

### Installazione come app (consigliata)
Scarica il pacchetto per il tuo sistema dalla pagina [Releases](https://github.com/PlayerintheBUG/GSMM/releases/latest):

| Sistema | File | Cosa fa |
|---|---|---|
| **Windows** | `GSMM-Setup-windows-x86_64.exe` | Installer classico (senza permessi di amministratore): icona nel menu Start, sul desktop (opzionale) e `gsmm` nel PATH (opzionale). |
| **Linux (Ubuntu, Debian, Mint…)** | `gsmm_<versione>_amd64.deb` / `_arm64.deb` | Doppio clic o `sudo apt install ./gsmm_*.deb`: compare "GSMM" nel menu delle applicazioni. |
| **Linux (qualsiasi)** | `gsmm-<versione>-gsmm-linux-x86_64.tar.gz` | Estrai e lancia `./install.sh` (installa in `~/.local`, niente sudo; `./install.sh --uninstall` per toglierlo). |
| **macOS** | `GSMM-macos.dmg` | Trascina **GSMM** in Applicazioni. Al primo avvio: tasto destro → **Apri** (l'app non è firmata da Apple). |

Quando apri **GSMM** dall'icona si apre una finestra di terminale con il **pannello GSMM**, esattamente come se avessi scritto `gsmm` in un terminale:

* a sinistra l'elenco dei tuoi server (● acceso, ○ spento, ◐ acceso da un servizio/altra finestra);
* a destra informazioni, CPU/RAM e la **console live** del server scelto, con la riga per i comandi;
* in alto l'indirizzo della **Web UI, già attiva**: premi **W** e si apre nel browser **già collegata** (niente token da copiare).

Puoi gestire **più server contemporaneamente** sia dal pannello sia dalla web: è lo stesso programma, quindi un server avviato da una parte si vede e si ferma anche dall'altra.

| Tasto | Azione |
|---|---|
| `↑` `↓` | scegli il server |
| `S` / `X` / `R` | avvia / ferma (salvando) / riavvia |
| `Invio` | scrivi un comando nella console (`↑↓` = cronologia, `Esc` = chiudi) |
| `PagSu` `PagGiù` | scorri la console |
| `B` | backup del mondo |
| `W` | apri l'interfaccia web |
| `N` / `A` / `D` | nuovo server (wizard) / aggiungi esistente / togli dall'elenco |
| `?` | aiuto (mostra anche il token per accedere da un altro browser) |
| `Q` | esci: i server accesi vengono salvati e fermati |

Anche chiudendo la finestra del terminale i server vengono salvati e fermati. Le opzioni: `gsmm app --port 8090`, `--no-web`, `--open` (apre subito il browser).

### Prerequisiti
* [Rust & Cargo](https://rustup.rs/) (1.75+)
* Java compatibile con la versione di Minecraft: **Java 25** per 26.x, Java 21 per 1.20.5–1.21.x, Java 17 per 1.17–1.20.4

### Compilazione dal sorgente
```bash
# Clona il repository
git clone https://github.com/PlayerintheBUG/GSMM.git
cd GSMM

# Compila la build ottimizzata
cargo build --release

# (Opzionale su Linux/macOS) Installa il binario a livello globale
sudo cp target/release/gsmm /usr/local/bin/
```

---

## 🛠️ Guida ai Comandi CLI

### 1. Inizializzazione Server (`init`)
Crea e configura una nuova istanza di Minecraft:
```bash
# Modalità wizard interattivo con menu a frecce
gsmm init

# Oppure configurazione rapida diretta con nome per il registro
gsmm init -v 26.4 -l fabric -r 4096 -n survival -m "lithium,ferrite-core"

# Senza -v viene usata l'ultima release di Minecraft
```

### 2. Gestione Multi-Server (`server`)
Gestisci le istanze registrate nel registro globale:
```bash
# Elenca tutti i server registrati e il loro stato
gsmm server list

# Aggiunge un server esistente al registro (dalla cartella corrente o specificando il percorso)
gsmm server add survival
gsmm server add creative --path /home/utente/minecraft/creative

# Rimuove un server dal registro (i file non vengono eliminati)
gsmm server remove creative
```

### 3. Avvio e Console Live (`start`)
```bash
# Avvia il server nella cartella corrente (console interattiva in primo piano)
gsmm start

# Oppure specificando un limite temporaneo di RAM (MB)
gsmm start --ram 8192

# Modalità daemon/supervisore: log su stdout, arresto graceful con Ctrl+C o SIGTERM,
# auto-restart in caso di crash (se abilitato nella config del server)
gsmm start --daemon -d /percorso/server

# Arresta un server gestito da un altro processo GSMM (anche da un'altra sessione SSH)
gsmm stop -d /percorso/server
```
* Tutti i comandi agiscono sulla cartella corrente; usa `-d <cartella>` per indicarne un'altra.
* `gsmm stop` invia `stop` via **RCON** se attivo, altrimenti SIGTERM al processo Java (letto da `server.lock`): in entrambi i casi il mondo viene salvato.
* Su **Windows** serve RCON (`gsmm rcon enable` sui server creati con versioni precedenti di GSMM). `gsmm stop --force` chiude il processo **senza salvare**.
* Il tempo concesso al server per salvare è `stop_timeout_secs` in `.gsmm.json` (default 90 s); poi SIGTERM e solo alla fine la chiusura forzata.
* Il lock file impedisce doppii avvii sulla stessa directory, anche da processi GSMM diversi (CLI e Web UI).

Durante l'esecuzione, la console accetta sia comandi Minecraft che comandi speciali GSMM:
* **Comandi Minecraft**: `help`, `op nome`, `whitelist add nome`, `stop`
* **Comandi GSMM in tempo reale**:
  * `!status` $\rightarrow$ Mostra PID, CPU %, RAM reale usata su totale configurato e Uptime.
  * `!check` $\rightarrow$ Mostra IP LAN, IP Pubblico e diagnostica porta.
  * `!backup` $\rightarrow$ Esegue un backup compresso istantaneo del mondo.
  * `!mod search <query>` $\rightarrow$ Cerca mod su Modrinth.
  * `!mod add <slug>` $\rightarrow$ Scarica e installa mod al volo in `mods/`.
  * `!mod list` $\rightarrow$ Elenca le mod attualmente presenti.
  * `!mod remove <file>` $\rightarrow$ Rimuove una mod.
  * `!help` $\rightarrow$ Mostra l'elenco dei comandi GSMM disponibili.

### 4. Interfaccia Grafica Web (`web`)
```bash
# Avvia la Web UI sulla porta predefinita (8080), solo su questa macchina
gsmm web

# Raggiungibile dalla LAN + porta personalizzata, senza aprire il browser
gsmm web --port 3000 --no-open --host 0.0.0.0
```
* All'avvio viene stampato a terminale un **Token di sicurezza**.
* Apri il browser, inserisci il token per autenticarti.
* Accesso limitato a **1 solo dispositivo alla volta** (la sessione scade dopo 1 ora di inattività).
* Dalla Web UI (italiano/inglese, 5 temi, adatta anche al telefono) puoi controllare tutti i server registrati e crearne di nuovi:
  * **Panoramica** con stato, giocatori online, CPU/RAM, grafico storico e indirizzo da condividere.
  * **Console** con filtri selezionabili (comandi, entrate/uscite, chat, progressi e morti, avvisi, errori), ricerca con evidenziazione, colori in stile Minecraft e **suggerimenti dei comandi** come in gioco (Tab per completare).
  * **Log salvati**: consulta i log di ogni avvio (`logs/`, anche `.gz`) e cerca in tutti contemporaneamente.
  * **Giocatori** (whitelist, operatori, kick/ban), **Backup** (lista, ripristino, eliminazione), **Proprietà del mondo** (`server.properties` con spiegazioni), mod/plugin da Modrinth, rete, RAM e aggiornamenti.
  * **Modalità esperto** per mostrare le opzioni avanzate.
* I server avviati da un altro processo (daemon/servizio) compaiono come "gestito altrove": puoi arrestarli, ma console e metriche sono disponibili solo nel processo che li gestisce.
* Chiudendo la Web UI (Ctrl+C) i server avviati da lì vengono arrestati salvando il mondo.

### 5. Installazione come Servizio di Sistema (`service`)
Rende l'avvio del server automatico all'accensione della macchina:
```bash
# Installa come servizio (systemd su Linux, launchd su macOS, scheduler su Windows)
gsmm service install

# Con nome personalizzato
gsmm service install --name survival

# Controlla lo stato o disinstalla il servizio
gsmm service status survival
gsmm service uninstall survival
```

### 6. Aggiornamento Versione & Cambio Loader (`upgrade`)
```bash
# Wizard interattivo
gsmm upgrade

# Diretto da riga di comando
gsmm upgrade --version 26.4 --loader fabric --backup true
```
*Scarica i nuovi file e aggiorna la configurazione mantenendo inalterato il mondo.*
* Mod e plugin presenti su Modrinth vengono aggiornati insieme al server (`--no-update-mods` per lasciarli come sono). Quelli scaricati altrove vengono elencati: vanno controllati a mano.
* Se una mod/plugin non ha una versione per la nuova versione, o se Modrinth non risponde, l'upgrade si ferma prima di toccare il server (`--ignore-incompatible` per procedere).
* Tornare a una versione precedente richiede `--allow-downgrade`: Minecraft non supporta il downgrade dei mondi.

### 7. Backup del Mondo (`backup`)
```bash
# Crea un backup compresso (con save-off/save-all flush se il server è attivo)
gsmm backup create

# Elenca i backup disponibili con dimensione
gsmm backup list

# Ripristina un backup (chiede conferma; -y per saltarla). Il server deve essere fermo.
gsmm backup restore world_backup_1765900000.tar.gz
```
* Gli archivi `.tar.gz` vengono salvati nella cartella `backups/` della directory del server.
* **Retention automatica**: vengono conservati i 10 backup più recenti (`gsmm backup create --keep 20` per cambiarlo).

### 8. Gestione Mod da CLI (`mod`)
```bash
gsmm mod search "voice chat"       # Cerca mod (o plugin su Paper/Purpur) compatibili su Modrinth
gsmm mod add simple-voice-chat     # Installa con risoluzione automatica delle dipendenze
gsmm mod list                      # Elenca il contenuto di mods/ (o plugins/)
gsmm mod update --check            # Mostra gli aggiornamenti disponibili
gsmm mod update                    # Aggiorna mod/plugin alla versione più recente compatibile (a server spento)
gsmm mod remove voicechat          # Rimuove per nome file o per inizio del nome
```

### 10. RCON (`rcon`)
```bash
gsmm rcon enable                   # Attiva RCON con password casuale (poi riavvia il server)
gsmm rcon exec list                # Esegue un comando sul server, anche se avviato da un altro processo
```

### 9. Verifica di Rete (`check`)
```bash
gsmm check
gsmm check --port 25565
```
*Fornisce gli indirizzi IP (LAN e WAN) formattati e pronti da condividere con altri giocatori.*

---

## ⚙️ Configurazione del Server (`.gsmm.json`)

Ogni directory server contiene un file `.gsmm.json` con la configurazione GSMM. Campi principali:

| Campo | Tipo | Descrizione |
|---|---|---|
| `name` | string | Nome/MOTD del server |
| `mc_version` | string | Versione di Minecraft (es. `26.4` o `1.21.1`) |
| `loader` | string | `vanilla`, `paper`, `purpur`, `fabric`, `forge`, `neoforge` |
| `server_jar` | string | Nome del jar principale |
| `java_path` | string/null | Percorso Java personalizzato (auto-rilevato se null) |
| `ram_min_mb` / `ram_max_mb` | number | Heap JVM in MB (`-Xms` / `-Xmx`) |
| `port` | number | Porta del server (sincronizzata con `server.properties`) |
| `jvm_args` | array | Flag JVM aggiuntivi |
| `launch_args_file` | string/null | File `@args` per i launcher moderni Forge/NeoForge |
| `auto_restart` | bool | Auto-restart dopo un crash (usato da `start --daemon`) |
| `discord_webhook_url` | string/null | Webhook Discord per notifiche avvio/arresto/crash |
| `stop_timeout_secs` | number | Secondi concessi al server per salvare e uscire (default 90) |

---

## 📁 Struttura del Progetto

```text
GSMM/
├── src/
│   ├── main.rs            # Entry point dell'applicazione
│   ├── app/               # Pannello TUI (`gsmm app`): multi-server + Web UI nello stesso processo
│   ├── cli/               # Parser argomenti clap, comandi e wizard interattivo
│   ├── core/
│   │   ├── config.rs      # Gestione file di configurazione (.gsmm.json)
│   │   ├── java.rs        # Rilevamento e validazione versioni Java
│   │   ├── process.rs     # Gestore del processo Java, lock anti-doppio-avvio, supervisore daemon
│   │   ├── metrics.rs     # Monitor risorse ultra-leggero (CPU, RAM, Uptime, storico)
│   │   ├── mcversion.rs   # Parsing/confronto versioni (1.X.Y e ANNO.DROP) e Java richiesto
│   │   ├── rcon.rs        # Client RCON (arresto e salvataggio cross-processo)
│   │   └── backup.rs      # Backup/ripristino archivi compressi tar.gz con retention
│   ├── downloader/        # Client API Mojang, PaperMC, Purpur, Fabric, Forge, NeoForge e Modrinth
│   ├── network/           # Diagnostica IP LAN/WAN e verifica porte
│   ├── registry/          # Registro globale multi-server (~/.config/gsmm/registry.json)
│   ├── service/           # Gestione servizi di sistema (systemd, launchd, task scheduler)
│   └── web/               # Server Axum, middleware token auth, WebSocket e Web UI embedded
├── packaging/         # Icone, .desktop + install.sh (Linux), Inno Setup (Windows), GSMM.app (macOS)
├── Cargo.toml
└── LICENSE
```

---

## 📄 Licenza

Questo progetto è rilasciato sotto licenza **GNU General Public License v3.0 (GPL-3.0)**. Consulta il file [LICENSE](LICENSE) per i dettagli completi.
