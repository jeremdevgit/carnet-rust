//! Mise à jour automatique signée.
//!
//! Source : la dernière version publiée sur GitHub (jeremdevgit/carnet-rust).
//! Un fichier téléchargé n'est utilisé que si sa signature minisign (clé
//! publique embarquée ci-dessous) est valide ET liée au nom du fichier et à la
//! version annoncée : un ancien fichier signé ne peut pas être présenté comme
//! une version plus récente.
//!
//! Le fichier contient, dans l'ordre : la configuration, la logique pure
//! (versions, choix des fichiers, signature), le réseau, le contrôleur utilisé
//! par l'interface, puis l'installation par l'installateur Inno Setup (propre à Carnet de notes).

use semver::Version;
use serde::Deserialize;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

// ── configuration ────────────────────────────────────────────────────────

pub const REPO: &str = "jeremdevgit/carnet-rust";
/// Clé publique minisign (fichier .pub encodé en base64, tel que généré par `tauri signer generate`).
pub const PUBLIC_KEY_B64: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IDdDQTA2QTFGMUM2NEM0RUYKUldUdnhHUWNIMnFnZkVYK05hTzdVRFYvQ2o1SG1DZG4rRE1EOGNIRUdxQWx4eTFCN0hxSkMrYnUK";
pub const INCLUDE_PRERELEASES: bool = false;
pub const APP_NAME: &str = "CarnetDeNotes";
/// Taille maximale d'un fichier de mise à jour.
pub const MAX_ASSET_BYTES: u64 = 200 * 1024 * 1024;
const MAX_API_BYTES: u64 = 4 * 1024 * 1024;
const MAX_NOTES_CHARS: usize = 1500;
const FIRST_CHECK_DELAY: Duration = Duration::from_secs(10);
const CHECK_INTERVAL: Duration = Duration::from_secs(24 * 3600);

pub fn current_version() -> Version {
    Version::parse(env!("CARGO_PKG_VERSION")).expect("version Cargo valide")
}

/// Nom exact de l'installateur publié pour une version (Inno Setup, voir installer/windows.iss).
pub fn installer_name(version: &Version) -> String {
    format!("CarnetDeNotes-{version}-Windows-x64-Setup.exe")
}

// ── erreurs ──────────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq)]
pub enum UpdateError {
    Network(String),
    BadData(String),
    BadSignature(String),
    TooLarge,
    Io(String),
    /// Droits insuffisants pour remplacer l'application (installation système).
    NotWritable(String),
}

impl std::fmt::Display for UpdateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            UpdateError::Network(e) => write!(f, "network: {e}"),
            UpdateError::BadData(e) => write!(f, "invalid data: {e}"),
            UpdateError::BadSignature(e) => write!(f, "signature refused: {e}"),
            UpdateError::TooLarge => write!(f, "file too large"),
            UpdateError::Io(e) => write!(f, "disk: {e}"),
            UpdateError::NotWritable(e) => write!(f, "not writable: {e}"),
        }
    }
}

impl std::error::Error for UpdateError {}

fn io_err(e: std::io::Error) -> UpdateError {
    match e.kind() {
        std::io::ErrorKind::PermissionDenied => UpdateError::NotWritable(e.to_string()),
        _ => UpdateError::Io(e.to_string()),
    }
}

// ── logique pure : versions, versions publiées, choix des fichiers ───────

#[derive(Debug, Clone, PartialEq)]
pub struct Asset {
    pub name: String,
    pub url: String,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Release {
    pub version: Version,
    pub tag: String,
    pub notes: String,
    pub prerelease: bool,
    pub assets: Vec<Asset>,
}

/// Ce que l'interface propose à l'utilisateur.
#[derive(Debug, Clone, PartialEq)]
pub struct Offer {
    pub version: Version,
    pub notes: String,
    /// Page de la version sur GitHub (toujours construite par nous, jamais lue du réseau).
    pub page: String,
    /// Fichier et signature, absents si cette plateforme n'a pas de mise à jour automatique.
    pub files: Option<(Asset, Asset)>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Check {
    UpToDate,
    Available(Offer),
}

#[derive(Deserialize)]
struct RawAsset {
    name: String,
    #[serde(default)]
    browser_download_url: String,
    #[serde(default)]
    size: u64,
}

#[derive(Deserialize)]
struct RawRelease {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    assets: Vec<RawAsset>,
}

/// « v1.2.3 » ou « 1.2.3-alpha.1 » : le « v » est ignoré.
pub fn parse_tag(tag: &str) -> Option<Version> {
    let t = tag.trim();
    let t = t.strip_prefix(['v', 'V']).unwrap_or(t);
    Version::parse(t).ok()
}

/// Lit la réponse de `/releases/latest` (un objet) ou de `/releases` (une liste).
/// Les brouillons et les étiquettes qui ne sont pas des versions sont ignorés.
pub fn parse_releases(json: &str) -> Result<Vec<Release>, UpdateError> {
    let value: serde_json::Value =
        serde_json::from_str(json).map_err(|e| UpdateError::BadData(e.to_string()))?;
    let items = match value {
        serde_json::Value::Array(a) => a,
        obj @ serde_json::Value::Object(_) => vec![obj],
        _ => return Err(UpdateError::BadData("unexpected JSON".into())),
    };
    let mut out = Vec::new();
    for item in items {
        let Ok(raw) = serde_json::from_value::<RawRelease>(item) else {
            continue;
        };
        if raw.draft {
            continue;
        }
        let Some(version) = parse_tag(&raw.tag_name) else {
            continue;
        };
        if !tag_is_plain(&raw.tag_name) {
            continue;
        }
        out.push(Release {
            version,
            tag: raw.tag_name,
            notes: clean_notes(raw.body.as_deref().unwrap_or("")),
            prerelease: raw.prerelease,
            assets: raw
                .assets
                .into_iter()
                .map(|a| Asset {
                    name: a.name,
                    url: a.browser_download_url,
                    size: a.size,
                })
                .collect(),
        });
    }
    Ok(out)
}

/// L'étiquette sert à construire une adresse : caractères simples seulement.
fn tag_is_plain(tag: &str) -> bool {
    !tag.is_empty()
        && tag.len() <= 64
        && tag
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '+'))
}

/// La plus récente (numéro de version, pas date). Sans `include_prereleases`,
/// ni les préversions GitHub ni les numéros « -alpha » ne sont retenus.
pub fn pick_latest(releases: Vec<Release>, include_prereleases: bool) -> Option<Release> {
    releases
        .into_iter()
        .filter(|r| include_prereleases || (!r.prerelease && r.version.pre.is_empty()))
        .max_by(|a, b| a.version.cmp(&b.version))
}

/// Seules les versions strictement plus récentes sont proposées (jamais de retour en arrière).
pub fn is_newer(current: &Version, candidate: &Version) -> bool {
    candidate > current
}

/// Notes affichées en texte brut : pas de caractères de contrôle, longueur bornée.
pub fn clean_notes(body: &str) -> String {
    let text: String = body
        .replace("\r\n", "\n")
        .chars()
        .filter(|c| *c == '\n' || *c == '\t' || !c.is_control())
        .collect();
    let text = text.trim();
    if text.chars().count() <= MAX_NOTES_CHARS {
        return text.to_string();
    }
    let cut: String = text.chars().take(MAX_NOTES_CHARS).collect();
    format!("{}…", cut.trim_end())
}

/// Page de la version, construite à partir de l'étiquette vérifiée.
pub fn release_page(tag: &str) -> String {
    format!("https://github.com/{REPO}/releases/tag/{tag}")
}

/// Lien de repli vers la page d'une version (le seul lien GitHub que l'interface
/// peut ouvrir en plus de l'auteur) : préfixe exact + étiquette simple.
pub fn is_release_page(url: &str) -> bool {
    let prefix = format!("https://github.com/{REPO}/releases/tag/");
    url.strip_prefix(&prefix).is_some_and(tag_is_plain)
}

/// L'adresse d'un fichier doit être un téléchargement de CE dépôt.
pub fn asset_url_ok(url: &str) -> bool {
    let prefix = format!("https://github.com/{REPO}/releases/download/");
    url.starts_with(&prefix)
        && url.len() <= 512
        && url.chars().all(|c| c.is_ascii_graphic())
        && !url.contains("..")
}

/// Hôtes autorisés (liste fermée) : l'API, le dépôt et le stockage des fichiers de GitHub.
const ALLOWED_HOSTS: [&str; 4] = [
    "api.github.com",
    "github.com",
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
];

/// Redirections autorisées : HTTPS, hôte de la liste fermée, sans port ni identifiants.
pub fn host_allowed(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    ALLOWED_HOSTS.contains(&host.to_ascii_lowercase().as_str())
}

fn find_asset<'a>(release: &'a Release, name: &str) -> Option<&'a Asset> {
    release
        .assets
        .iter()
        .find(|a| a.name == name)
        .filter(|a| asset_url_ok(&a.url) && a.size > 0 && a.size <= MAX_ASSET_BYTES)
}

/// Décide quoi proposer. `file_name` : nom exact du fichier attendu, sa
/// signature s'appelle `<nom>.sig`.
pub fn decide(current: &Version, release: &Release, file_name: Option<&str>) -> Check {
    if !is_newer(current, &release.version) {
        return Check::UpToDate;
    }
    let files = file_name.and_then(|name| {
        let file = find_asset(release, name)?;
        let sig = find_asset(release, &format!("{name}.sig"))?;
        // une signature minisign fait quelques centaines d'octets
        (sig.size <= 16 * 1024).then(|| (file.clone(), sig.clone()))
    });
    Check::Available(Offer {
        version: release.version.clone(),
        notes: release.notes.clone(),
        page: release_page(&release.tag),
        files,
    })
}

// ── signature ────────────────────────────────────────────────────────────

fn b64(text: &[u8]) -> Result<Vec<u8>, UpdateError> {
    use base64::Engine;
    let clean: Vec<u8> = text
        .iter()
        .copied()
        .filter(|b| !b.is_ascii_whitespace())
        .collect();
    base64::engine::general_purpose::STANDARD
        .decode(clean)
        .map_err(|e| UpdateError::BadSignature(e.to_string()))
}

/// Vérifie `data` : signature minisign (le `.sig` est le base64 du fichier de
/// signature), puis commentaire signé « file:<nom> » et « version:<x> ».
pub fn verify_signature(
    public_key_b64: &str,
    sig_file: &[u8],
    data: &[u8],
    file_name: &str,
    version: &Version,
) -> Result<(), UpdateError> {
    let bad = |e: minisign_verify::Error| UpdateError::BadSignature(e.to_string());
    if sig_file.iter().all(|b| b.is_ascii_whitespace()) {
        return Err(UpdateError::BadSignature("signature missing".into()));
    }
    let key_text = String::from_utf8(b64(public_key_b64.as_bytes())?)
        .map_err(|_| UpdateError::BadSignature("public key".into()))?;
    let public_key = minisign_verify::PublicKey::decode(&key_text).map_err(bad)?;
    let sig_text = String::from_utf8(b64(sig_file)?)
        .map_err(|_| UpdateError::BadSignature("signature text".into()))?;
    let signature = minisign_verify::Signature::decode(&sig_text).map_err(bad)?;
    public_key.verify(data, &signature, false).map_err(bad)?;
    let comment = signature.trusted_comment();
    let field = |key: &str| comment.split('\t').find_map(|part| part.strip_prefix(key));
    if field("file:") != Some(file_name) {
        return Err(UpdateError::BadSignature(
            "signature is for another file".into(),
        ));
    }
    if field("version:") != Some(version.to_string().as_str()) {
        return Err(UpdateError::BadSignature(
            "signature is for another version".into(),
        ));
    }
    Ok(())
}

// ── réseau ───────────────────────────────────────────────────────────────

fn client(timeout: Duration) -> Result<reqwest::blocking::Client, UpdateError> {
    static TLS: std::sync::Once = std::sync::Once::new();
    TLS.call_once(|| {
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
    reqwest::blocking::Client::builder()
        // chaque redirection doit rester chez GitHub
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() < 5 && host_allowed(attempt.url().as_str()) {
                attempt.follow()
            } else {
                attempt.stop()
            }
        }))
        .https_only(true)
        .timeout(timeout)
        .connect_timeout(Duration::from_secs(5))
        .user_agent(user_agent())
        .min_tls_version(reqwest::tls::Version::TLS_1_2)
        .build()
        .map_err(|e| UpdateError::Network(e.to_string()))
}

fn user_agent() -> String {
    format!("{APP_NAME}/{}", env!("CARGO_PKG_VERSION"))
}

fn get(
    client: &reqwest::blocking::Client,
    url: &str,
    accept: &str,
) -> Result<reqwest::blocking::Response, UpdateError> {
    if !host_allowed(url) {
        return Err(UpdateError::Network("host not allowed".into()));
    }
    let response = client
        .get(url)
        .header("Accept", accept)
        .send()
        .map_err(|e| UpdateError::Network(e.to_string()))?;
    if response.status().as_u16() != 200 {
        return Err(UpdateError::Network(format!(
            "HTTP {}",
            response.status().as_u16()
        )));
    }
    Ok(response)
}

/// Copie `reader` vers `writer` sans dépasser `max` octets ; `progress(copié)`.
pub fn copy_limited(
    reader: &mut dyn Read,
    writer: &mut dyn Write,
    max: u64,
    progress: &mut dyn FnMut(u64),
) -> Result<u64, UpdateError> {
    let mut buf = vec![0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        let n = reader
            .read(&mut buf)
            .map_err(|e| UpdateError::Network(e.to_string()))?;
        if n == 0 {
            return Ok(total);
        }
        total += n as u64;
        if total > max {
            return Err(UpdateError::TooLarge);
        }
        writer.write_all(&buf[..n]).map_err(io_err)?;
        progress(total);
    }
}

fn fetch_text(url: &str, max: u64) -> Result<Vec<u8>, UpdateError> {
    let mut response = get(
        &client(Duration::from_secs(30))?,
        url,
        "application/vnd.github+json",
    )?;
    let mut out = Vec::new();
    copy_limited(&mut response, &mut out, max, &mut |_| {})?;
    Ok(out)
}

/// Interroge GitHub et décide s'il y a une version plus récente.
pub fn check_for_update() -> Result<Check, UpdateError> {
    let url = if INCLUDE_PRERELEASES {
        format!("https://api.github.com/repos/{REPO}/releases?per_page=10")
    } else {
        format!("https://api.github.com/repos/{REPO}/releases/latest")
    };
    let json = fetch_text(&url, MAX_API_BYTES)?;
    let json = String::from_utf8(json).map_err(|e| UpdateError::BadData(e.to_string()))?;
    let latest = pick_latest(parse_releases(&json)?, INCLUDE_PRERELEASES);
    Ok(match latest {
        Some(r) => decide(&current_version(), &r, Some(&installer_name(&r.version))),
        None => Check::UpToDate,
    })
}

fn download(
    asset: &Asset,
    dest: &mut dyn Write,
    progress: &mut dyn FnMut(u64),
) -> Result<(), UpdateError> {
    if !asset_url_ok(&asset.url) || asset.size == 0 || asset.size > MAX_ASSET_BYTES {
        return Err(UpdateError::BadData("asset".into()));
    }
    let mut response = get(
        &client(Duration::from_secs(15 * 60))?,
        &asset.url,
        "application/octet-stream",
    )?;
    let total = copy_limited(&mut response, dest, asset.size, progress)?;
    if total != asset.size {
        return Err(UpdateError::BadData("size differs from the release".into()));
    }
    Ok(())
}

// ── contrôleur (partagé avec l'interface) ────────────────────────────────

#[derive(Debug, Clone, PartialEq)]
pub enum Status {
    Idle,
    Checking,
    UpToDate,
    Available(Offer),
    Downloading {
        done: u64,
        total: u64,
    },
    Verifying,
    Installing,
    /// L'installation est terminée : l'interface relance l'application.
    Ready,
    Failed(String),
}

struct Inner {
    status: Status,
    /// Version masquée par « Plus tard » jusqu'au prochain lancement.
    dismissed: Option<Version>,
    /// La dernière recherche a été demandée par l'utilisateur (erreurs visibles).
    manual: bool,
}

/// Résultat d'une demande d'installation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum InstallStart {
    Started,
    /// Rien à installer (pas de mise à jour automatique pour cette offre).
    NoOffer,
    /// Une recherche ou une installation est déjà en cours.
    Busy,
}

#[derive(Clone)]
pub struct Updater {
    inner: Arc<Mutex<Inner>>,
    repaint: Arc<dyn Fn() + Send + Sync>,
}

impl Updater {
    pub fn new(repaint: impl Fn() + Send + Sync + 'static) -> Self {
        Updater {
            inner: Arc::new(Mutex::new(Inner {
                status: Status::Idle,
                dismissed: None,
                manual: false,
            })),
            repaint: Arc::new(repaint),
        }
    }

    fn set(&self, status: Status) {
        if let Ok(mut g) = self.inner.lock() {
            g.status = status;
        }
        (self.repaint)();
    }

    pub fn status(&self) -> Status {
        self.inner
            .lock()
            .map(|g| g.status.clone())
            .unwrap_or(Status::Idle)
    }

    /// Offre à afficher : pas celle masquée par « Plus tard ».
    pub fn visible_offer(&self) -> Option<Offer> {
        let g = self.inner.lock().ok()?;
        match &g.status {
            Status::Available(o) if g.dismissed.as_ref() != Some(&o.version) => Some(o.clone()),
            _ => None,
        }
    }

    pub fn dismiss(&self) {
        if let Ok(mut g) = self.inner.lock()
            && let Status::Available(o) = &g.status
        {
            g.dismissed = Some(o.version.clone());
        }
        (self.repaint)();
    }

    /// Une opération est-elle en cours ?
    pub fn busy(&self) -> bool {
        matches!(
            self.status(),
            Status::Checking
                | Status::Downloading { .. }
                | Status::Verifying
                | Status::Installing
                | Status::Ready
        )
    }

    /// Lance une recherche en arrière-plan. `manual` : l'utilisateur l'a demandée
    /// (les erreurs sont alors affichées, sinon elles restent silencieuses).
    pub fn check(&self, manual: bool) {
        if self.busy() {
            return;
        }
        if let Ok(mut g) = self.inner.lock() {
            g.manual = manual;
            g.status = Status::Checking;
        }
        (self.repaint)();
        let this = self.clone();
        std::thread::spawn(move || {
            let result = check_for_update();
            let manual = this.inner.lock().map(|g| g.manual).unwrap_or(false);
            this.set(match result {
                Ok(Check::UpToDate) => Status::UpToDate,
                Ok(Check::Available(o)) => Status::Available(o),
                Err(e) if manual => Status::Failed(e.to_string()),
                Err(_) => Status::Idle,
            });
        });
    }

    /// « Installer » : démarre, ou dit clairement pourquoi rien ne démarre.
    pub fn install(&self) -> InstallStart {
        if self.busy() {
            return InstallStart::Busy;
        }
        let Some(offer) = self.visible_offer() else {
            return InstallStart::NoOffer;
        };
        let Some((file, sig)) = offer.files.clone() else {
            return InstallStart::NoOffer;
        };
        self.set(Status::Downloading {
            done: 0,
            total: file.size,
        });
        let this = self.clone();
        std::thread::spawn(move || {
            let result = install_offer(&offer.version, &file, &sig, &|s| this.set(s));
            this.set(match result {
                Ok(()) => Status::Ready,
                Err(e) => Status::Failed(e.to_string()),
            });
        });
        InstallStart::Started
    }
}

/// Planificateur : première recherche 10 s après le lancement, puis toutes les 24 h.
pub struct Schedule {
    next: Instant,
}

impl Schedule {
    pub fn new(start: Instant) -> Self {
        Schedule {
            next: start + FIRST_CHECK_DELAY,
        }
    }

    /// À appeler à chaque image : vrai quand une recherche est due.
    pub fn due(&mut self, now: Instant, enabled: bool) -> bool {
        if enabled && now >= self.next {
            self.next = now + CHECK_INTERVAL;
            return true;
        }
        false
    }

    /// Temps avant la prochaine échéance (pour demander un redessin).
    pub fn wait(&self, now: Instant) -> Duration {
        self.next.saturating_duration_since(now)
    }
}

// ── installation (propre à Carnet de notes) ──────────────────────────────

/// Écrit un fichier via `write` ; en cas d'échec (disque plein, droits…), le
/// fichier incomplet est supprimé et l'application existante n'est pas touchée.
pub fn stage_file(
    dest: &Path,
    write: impl FnOnce(&mut std::fs::File) -> Result<(), UpdateError>,
) -> Result<(), UpdateError> {
    match std::fs::remove_file(dest) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(io_err(e)),
    }
    let result = (|| {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(dest)
            .map_err(io_err)?;
        write(&mut file)?;
        file.sync_all().map_err(io_err)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(dest);
    }
    result
}

/// Dossier privé de téléchargement, dans le profil de l'utilisateur.
fn update_dir() -> Result<PathBuf, UpdateError> {
    directories::ProjectDirs::from("org", "jeremdevgit", "CarnetRust")
        .map(|d| d.data_local_dir().join("update"))
        .ok_or_else(|| UpdateError::Io("user data directory unavailable".into()))
}

/// Au démarrage : supprime les installateurs déjà utilisés (silencieux si encore verrouillés).
pub fn cleanup() {
    if let Ok(dir) = update_dir() {
        if let Ok(entries) = std::fs::read_dir(&dir) {
            for entry in entries.flatten() {
                let _ = std::fs::remove_file(entry.path());
            }
        }
        let _ = std::fs::remove_dir(&dir);
    }
}

/// Arguments de l'installateur : silencieux, sans redémarrage de Windows, puis
/// relance de Carnet de notes (entrée [Run] conditionnelle de windows.iss).
pub const INSTALLER_ARGS: [&str; 4] = [
    "/VERYSILENT",
    "/SUPPRESSMSGBOXES",
    "/NORESTART",
    "/RELAUNCH=1",
];

/// Télécharge l'installateur dans le dossier privé, vérifie sa signature sur ce
/// fichier, puis le lance en mode silencieux.
fn install_offer(
    version: &Version,
    file: &Asset,
    sig: &Asset,
    report: &dyn Fn(Status),
) -> Result<(), UpdateError> {
    if file.name != installer_name(version) {
        return Err(UpdateError::BadData("unexpected installer name".into()));
    }
    let dir = update_dir()?;
    std::fs::create_dir_all(&dir).map_err(io_err)?;
    let target = dir.join(&file.name);
    let total = file.size;
    report(Status::Downloading { done: 0, total });
    let mut last = Instant::now();
    stage_file(&target, |out| {
        download(file, out, &mut |done| {
            if last.elapsed() > Duration::from_millis(100) {
                last = Instant::now();
                report(Status::Downloading { done, total });
            }
        })
    })?;
    let result = (|| {
        report(Status::Verifying);
        let mut sig_bytes = Vec::new();
        let mut response = get(
            &client(Duration::from_secs(30))?,
            &sig.url,
            "application/octet-stream",
        )?;
        copy_limited(&mut response, &mut sig_bytes, sig.size, &mut |_| {})?;
        let data = std::fs::read(&target).map_err(io_err)?;
        verify_signature(PUBLIC_KEY_B64, &sig_bytes, &data, &file.name, version)?;
        report(Status::Installing);
        write_marker(version);
        std::process::Command::new(&target)
            .args(INSTALLER_ARGS)
            .spawn()
            .map_err(io_err)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&target);
        clear_marker();
    }
    result
}

// ── échec d'une installation silencieuse ─────────────────────────────────

/// Interprète le contenu de la marque posée avant l'installateur : si la
/// version visée n'est pas celle qui tourne, l'installation a échoué.
pub fn marker_outcome(content: &str, current: &Version) -> Option<Version> {
    parse_tag(content.trim()).filter(|target| target > current)
}

fn write_marker(version: &Version) {
    if let Some(path) = marker_path() {
        let _ = std::fs::write(path, version.to_string());
    }
}

fn clear_marker() {
    if let Some(path) = marker_path() {
        let _ = std::fs::remove_file(path);
    }
}

/// Version dont l'installation a échoué au dernier lancement (l'application a
/// été relancée avec l'ancienne version) ; lue une seule fois, à afficher.
pub fn failed_update() -> Option<Version> {
    static FAILED: std::sync::OnceLock<Option<Version>> = std::sync::OnceLock::new();
    FAILED
        .get_or_init(|| {
            let path = marker_path()?;
            let content = std::fs::read_to_string(&path).ok()?;
            let _ = std::fs::remove_file(&path);
            marker_outcome(&content, &current_version())
        })
        .clone()
}

fn marker_path() -> Option<PathBuf> {
    update_dir()
        .ok()?
        .parent()
        .map(|d| d.join("update-pending.txt"))
}

#[cfg(test)]
mod tests {

    // Clé et signatures de TEST (créées avec `tauri signer`), sans rapport avec la vraie clé.
    const TEST_PUBLIC_KEY: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IDQzQUI4REMyNTI3QkFCMjkKUldRcHEzdFN3bzJyUS9Penc2NW9idkNKNk51RmdsRCtwa3FhSHJkZXlteDQ1cmcwVnVZU2xDNUsK";
    const SIG_OK: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZSBmcm9tIHRhdXJpIHNlY3JldCBrZXkKUlVRcHEzdFN3bzJyUXpheGg5U1ozSDZ5b3dWdXFpaTVBMnl5b1pwZjBMVjltU29ub3F3ZVlkRE04Znp1SUphRkV2OWFTM3Y2ZTNmNHF4YXo0dFFBblJRZnlEWDJFMWxSV1FNPQp0cnVzdGVkIGNvbW1lbnQ6IHRpbWVzdGFtcDoxNzk2OTg5MzY4CWZpbGU6cGF5bG9hZC5iaW4JdmVyc2lvbjoxLjIuMy1hbHBoYS4xClNHUmhIVS8xM0tKM3dHenlzdlJvYWluUjRRVDdCcG0zbDhQNTE4WitZdjNNN0NBWndMdklvcFdwUlZ2OVU4KzBUWHNibXBWVCtjcEkzVGxmTTVhaEJ3PT0K";
    const SIG_NO_VERSION: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZSBmcm9tIHRhdXJpIHNlY3JldCBrZXkKUlVRcHEzdFN3bzJyUXpSblo3QWZpVmFSeXR2eVpwa1BiamZ4cWVaYUxaT3oxWXBsWkphTThCUmNMaCtpZUM4OFVsblJJRWtGUnpuL29rS2hEM2M5S3ZYbjB6eUpFV1lWTVFrPQp0cnVzdGVkIGNvbW1lbnQ6IHRpbWVzdGFtcDoxNzk2OTg5NTI0CWZpbGU6cGF5bG9hZC5iaW4KNE1ZWG9Db1hXOCtVRWJQQTkwSW41VWIxWlFGaXdQS01xYWNneXNaNkE2aXdpRzQ5Rnp0VW9rRWtkQzdyNHFuemNqVldiY2R0R09lVG1RSXUwWkgwRFE9PQo=";
    const SIG_OTHER_KEY: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZSBmcm9tIHRhdXJpIHNlY3JldCBrZXkKUlVSSXVYck1sZEdQM0g4SmRrRGswVURDL0hsUlhaMGJlbWNQaTRCZ0pxbXllVTFMb3BLRnBmaFVETEhmQ0RPV1p4OU5XRXorbnFkYlhVN2hxaGxkM0szM3V5cjNLZnd5SFFFPQp0cnVzdGVkIGNvbW1lbnQ6IHRpbWVzdGFtcDoxNzk2OTg5NTI1CWZpbGU6cGF5bG9hZC5iaW4JdmVyc2lvbjoxLjIuMy1hbHBoYS4xCjMyeE1PRitrcGhIRXR6YkxGWlFEZksyMXNVMnowcXdFenRUM2NCOHV3K3EzSXlwL1A0TTY3aDlObUhEYzRoK2ViTjA1MHBSYmRhTG91RHVrbWZxQkFnPT0K";
    const PAYLOAD: &[u8] = b"hello update payload\n";
    const SIGNED_NAME: &str = "payload.bin";
    use super::*;

    fn v(s: &str) -> Version {
        Version::parse(s).unwrap()
    }

    fn release(tag: &str, pre: bool, assets: &[(&str, u64)]) -> Release {
        Release {
            version: parse_tag(tag).unwrap(),
            tag: tag.into(),
            notes: String::new(),
            prerelease: pre,
            assets: assets
                .iter()
                .map(|(n, s)| Asset {
                    name: (*n).into(),
                    url: format!("https://github.com/{REPO}/releases/download/{tag}/{n}"),
                    size: *s,
                })
                .collect(),
        }
    }

    // ── versions et préversions ──

    #[test]
    fn tags_with_or_without_v_are_parsed() {
        assert_eq!(parse_tag("v1.2.3"), Some(v("1.2.3")));
        assert_eq!(parse_tag("1.2.3"), Some(v("1.2.3")));
        assert_eq!(parse_tag(" V0.2.2-alpha.1 "), Some(v("0.2.2-alpha.1")));
        assert_eq!(parse_tag("nightly"), None);
        assert_eq!(parse_tag("v1.2"), None);
        assert_eq!(parse_tag(""), None);
    }

    #[test]
    fn only_strictly_newer_versions_are_offered() {
        assert!(is_newer(&v("1.2.3"), &v("1.2.4")));
        assert!(is_newer(&v("1.9.0"), &v("1.10.0")));
        assert!(!is_newer(&v("1.2.3"), &v("1.2.3")));
        assert!(!is_newer(&v("1.2.3"), &v("1.2.2")), "no downgrade");
        // préversions : alpha.2 > alpha.1, mais une préversion précède sa version finale
        assert!(is_newer(&v("0.2.2-alpha.1"), &v("0.2.2-alpha.2")));
        assert!(is_newer(&v("0.2.2-alpha.1"), &v("0.2.2")));
        assert!(!is_newer(&v("0.2.2"), &v("0.2.2-alpha.1")));
        assert!(is_newer(&v("0.2.2"), &v("0.2.3-alpha.1")));
    }

    #[test]
    fn latest_release_ignores_drafts_and_bad_tags() {
        let json = r#"[
            {"tag_name":"v1.0.0","draft":false,"prerelease":false,"body":"a","assets":[]},
            {"tag_name":"v2.0.0","draft":true,"prerelease":false,"body":"draft","assets":[]},
            {"tag_name":"latest","draft":false,"prerelease":false,"assets":[]},
            {"tag_name":"v1.1.0-alpha.1","draft":false,"prerelease":true,"assets":[]},
            {"tag_name":"v1.1.0-alpha.2","draft":false,"prerelease":true,"assets":[]}
        ]"#;
        let all = parse_releases(json).unwrap();
        assert_eq!(all.len(), 3);
        let stable = pick_latest(all.clone(), false).unwrap();
        assert_eq!(stable.version, v("1.0.0"));
        let any = pick_latest(all, true).unwrap();
        assert_eq!(any.version, v("1.1.0-alpha.2"));
    }

    #[test]
    fn single_object_and_garbage_json() {
        let one = r#"{"tag_name":"v3.0.0","prerelease":false,"assets":[]}"#;
        assert_eq!(parse_releases(one).unwrap().len(), 1);
        assert!(parse_releases("not json").is_err());
        assert!(parse_releases("42").is_err());
        assert!(parse_releases("[]").unwrap().is_empty());
    }

    #[test]
    fn prerelease_numbers_are_not_stable_even_if_flag_is_missing() {
        let r = release("v1.0.0-rc.1", false, &[]);
        assert!(pick_latest(vec![r], false).is_none());
    }

    #[test]
    fn tag_with_odd_characters_is_dropped() {
        let json = r#"[{"tag_name":"v1.0.0-a/../b","prerelease":false,"assets":[]}]"#;
        assert!(parse_releases(json).unwrap().is_empty());
    }

    // ── choix du fichier ──

    #[test]
    fn exact_asset_name_and_signature_are_required() {
        let r = release(
            "v1.1.0",
            false,
            &[("app.exe", 1000), ("app.exe.sig", 300), ("other.exe", 5)],
        );
        match decide(&v("1.0.0"), &r, Some("app.exe")) {
            Check::Available(o) => {
                let (f, s) = o.files.expect("files");
                assert_eq!(f.name, "app.exe");
                assert_eq!(s.name, "app.exe.sig");
                assert_eq!(o.page, release_page("v1.1.0"));
            }
            other => panic!("{other:?}"),
        }
        // fichier absent, nom proche, signature absente : pas d'installation automatique
        for (assets, wanted) in [
            (vec![("app.exe.sig", 300)], "app.exe"),
            (vec![("app.exe", 1000)], "app.exe"),
            (vec![("App.exe", 1000), ("App.exe.sig", 300)], "app.exe"),
            (vec![("app.exe", 1000), ("app.exe.sig", 300)], "other"),
        ] {
            let r = release("v1.1.0", false, &assets);
            match decide(&v("1.0.0"), &r, Some(wanted)) {
                Check::Available(o) => assert!(o.files.is_none(), "{assets:?}"),
                other => panic!("{other:?}"),
            }
        }
    }

    #[test]
    fn no_platform_asset_still_announces_the_version() {
        let r = release("v1.1.0", false, &[("app.exe", 1000), ("app.exe.sig", 300)]);
        match decide(&v("1.0.0"), &r, None) {
            Check::Available(o) => assert!(o.files.is_none()),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn same_or_older_release_is_up_to_date() {
        let r = release("v1.0.0", false, &[("app.exe", 1000), ("app.exe.sig", 300)]);
        assert_eq!(decide(&v("1.0.0"), &r, Some("app.exe")), Check::UpToDate);
        assert_eq!(decide(&v("1.0.1"), &r, Some("app.exe")), Check::UpToDate);
    }

    #[test]
    fn oversized_or_empty_assets_are_refused() {
        for size in [0, MAX_ASSET_BYTES + 1] {
            let r = release("v1.1.0", false, &[("app.exe", size), ("app.exe.sig", 300)]);
            match decide(&v("1.0.0"), &r, Some("app.exe")) {
                Check::Available(o) => assert!(o.files.is_none(), "size {size}"),
                other => panic!("{other:?}"),
            }
        }
        let r = release(
            "v1.1.0",
            false,
            &[("app.exe", 10), ("app.exe.sig", 1 << 20)],
        );
        match decide(&v("1.0.0"), &r, Some("app.exe")) {
            Check::Available(o) => assert!(o.files.is_none()),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn foreign_download_urls_are_refused() {
        assert!(asset_url_ok(&format!(
            "https://github.com/{REPO}/releases/download/v1/app.exe"
        )));
        for bad in [
            "http://github.com/jeremdevgit/x/releases/download/v1/app.exe".to_string(),
            "https://github.com/evil/lj-hub/releases/download/v1/app.exe".to_string(),
            format!("https://evil.example/{REPO}/releases/download/v1/app.exe"),
            format!("https://github.com/{REPO}/releases/download/../../x"),
            format!("https://github.com/{REPO}/releases/download/v1/a b"),
            format!("https://github.com.evil.example/{REPO}/releases/download/v1/a"),
        ] {
            assert!(!asset_url_ok(&bad), "{bad}");
        }
    }

    #[test]
    fn redirects_stay_on_github() {
        for ok in [
            "https://github.com/a/b",
            "https://api.github.com/repos/x",
            "https://objects.githubusercontent.com/abc?x=1",
            "https://release-assets.githubusercontent.com/abc",
        ] {
            assert!(host_allowed(ok), "{ok}");
        }
        for bad in [
            "http://github.com/a",
            "https://evil.example/github.com",
            "https://github.com.evil.example/a",
            "https://githubusercontent.com.evil.example/a",
            "https://user@github.com/a",
            "https://github.com:8443/a",
            "https://.githubusercontent.com/a",
            "https://evil.githubusercontent.com/a",
            "https://raw.githubusercontent.com/a",
            "https://uploads.github.com/a",
            "ftp://github.com/a",
            "",
        ] {
            assert!(!host_allowed(bad), "{bad}");
        }
    }

    #[test]
    fn notes_are_plain_bounded_text() {
        assert_eq!(clean_notes("a\r\nb"), "a\nb");
        assert_eq!(clean_notes("x\u{0}\u{7}y"), "xy");
        assert_eq!(
            clean_notes("<b>gras</b> [lien](http://x)"),
            "<b>gras</b> [lien](http://x)"
        );
        let long = "é".repeat(MAX_NOTES_CHARS + 50);
        let cut = clean_notes(&long);
        assert_eq!(cut.chars().count(), MAX_NOTES_CHARS + 1);
        assert!(cut.ends_with('…'));
    }

    // ── signature ──

    #[test]
    fn valid_signature_is_accepted() {
        verify_signature(
            TEST_PUBLIC_KEY,
            SIG_OK.as_bytes(),
            PAYLOAD,
            SIGNED_NAME,
            &v("1.2.3-alpha.1"),
        )
        .unwrap();
        // fin de ligne parasite dans le .sig
        verify_signature(
            TEST_PUBLIC_KEY,
            format!("{SIG_OK}\n").as_bytes(),
            PAYLOAD,
            SIGNED_NAME,
            &v("1.2.3-alpha.1"),
        )
        .unwrap();
    }

    #[test]
    fn missing_or_garbage_signature_is_refused() {
        for sig in ["", "  \n", "not base64 !!", "aGVsbG8="] {
            assert!(
                verify_signature(
                    TEST_PUBLIC_KEY,
                    sig.as_bytes(),
                    PAYLOAD,
                    SIGNED_NAME,
                    &v("1.2.3-alpha.1")
                )
                .is_err(),
                "{sig:?}"
            );
        }
    }

    #[test]
    fn modified_file_is_refused() {
        let mut data = PAYLOAD.to_vec();
        data[0] ^= 1;
        let e = verify_signature(
            TEST_PUBLIC_KEY,
            SIG_OK.as_bytes(),
            &data,
            SIGNED_NAME,
            &v("1.2.3-alpha.1"),
        );
        assert!(matches!(e, Err(UpdateError::BadSignature(_))));
        let e = verify_signature(
            TEST_PUBLIC_KEY,
            SIG_OK.as_bytes(),
            b"",
            SIGNED_NAME,
            &v("1.2.3-alpha.1"),
        );
        assert!(e.is_err());
    }

    #[test]
    fn signature_from_another_key_is_refused() {
        let e = verify_signature(
            TEST_PUBLIC_KEY,
            SIG_OTHER_KEY.as_bytes(),
            PAYLOAD,
            SIGNED_NAME,
            &v("1.2.3-alpha.1"),
        );
        assert!(matches!(e, Err(UpdateError::BadSignature(_))));
        // et la vraie clé de l'application ne valide pas une signature de test
        let e = verify_signature(
            PUBLIC_KEY_B64,
            SIG_OK.as_bytes(),
            PAYLOAD,
            SIGNED_NAME,
            &v("1.2.3-alpha.1"),
        );
        assert!(e.is_err());
    }

    #[test]
    fn signature_is_bound_to_file_name_and_version() {
        // un ancien fichier signé ne peut pas passer pour une version plus récente
        assert!(
            verify_signature(
                TEST_PUBLIC_KEY,
                SIG_OK.as_bytes(),
                PAYLOAD,
                SIGNED_NAME,
                &v("9.9.9")
            )
            .is_err()
        );
        assert!(
            verify_signature(
                TEST_PUBLIC_KEY,
                SIG_OK.as_bytes(),
                PAYLOAD,
                "autre.bin",
                &v("1.2.3-alpha.1")
            )
            .is_err()
        );
        // signature valide mais sans version liée : refusée
        assert!(
            verify_signature(
                TEST_PUBLIC_KEY,
                SIG_NO_VERSION.as_bytes(),
                PAYLOAD,
                SIGNED_NAME,
                &v("1.2.3-alpha.1")
            )
            .is_err()
        );
    }

    #[test]
    fn embedded_public_key_is_well_formed() {
        use base64::Engine;
        let raw = base64::engine::general_purpose::STANDARD
            .decode(PUBLIC_KEY_B64)
            .unwrap();
        let text = String::from_utf8(raw).unwrap();
        minisign_verify::PublicKey::decode(&text).unwrap();
    }

    // ── copie bornée ──

    struct FullDisk(usize);
    impl Write for FullDisk {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            if self.0 == 0 {
                return Err(std::io::Error::other("No space left on device"));
            }
            let n = buf.len().min(self.0);
            self.0 -= n;
            Ok(n)
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn copy_stops_at_the_limit() {
        let data = vec![7u8; 1000];
        let mut out = Vec::new();
        assert_eq!(
            copy_limited(&mut &data[..], &mut out, 1000, &mut |_| {}).unwrap(),
            1000
        );
        let mut out = Vec::new();
        assert_eq!(
            copy_limited(&mut &data[..], &mut out, 999, &mut |_| {}),
            Err(UpdateError::TooLarge)
        );
    }

    #[test]
    fn full_disk_is_reported() {
        let data = vec![1u8; 200_000];
        let r = copy_limited(&mut &data[..], &mut FullDisk(70_000), u64::MAX, &mut |_| {});
        assert!(matches!(r, Err(UpdateError::Io(_))), "{r:?}");
    }

    // ── planificateur ──

    #[test]
    fn schedule_waits_ten_seconds_then_a_day() {
        let t0 = Instant::now();
        let mut s = Schedule::new(t0);
        assert!(!s.due(t0 + Duration::from_secs(9), true));
        assert!(s.due(t0 + Duration::from_secs(10), true));
        assert!(!s.due(t0 + Duration::from_secs(3600), true));
        assert!(s.due(t0 + Duration::from_secs(10 + 24 * 3600), true));
    }

    #[test]
    fn disabled_schedule_never_fires_and_catches_up_when_enabled() {
        let t0 = Instant::now();
        let mut s = Schedule::new(t0);
        assert!(!s.due(t0 + Duration::from_secs(100), false));
        assert!(s.due(t0 + Duration::from_secs(101), true));
    }

    // ── Updater ──

    #[test]
    fn install_reports_busy_or_nothing_to_install() {
        let updater = Updater::new(|| {});
        assert_eq!(updater.install(), InstallStart::NoOffer);
        updater.inner.lock().unwrap().status = Status::Checking;
        assert_eq!(updater.install(), InstallStart::Busy);
        updater.inner.lock().unwrap().status = Status::Verifying;
        assert_eq!(updater.install(), InstallStart::Busy);
    }

    #[test]
    fn later_hides_the_offer_until_next_launch() {
        let updater = Updater::new(|| {});
        let offer = Offer {
            version: v("2.0.0"),
            notes: String::new(),
            page: release_page("v2.0.0"),
            files: None,
        };
        updater.inner.lock().unwrap().status = Status::Available(offer.clone());
        assert_eq!(updater.visible_offer(), Some(offer));
        updater.dismiss();
        assert_eq!(updater.visible_offer(), None);
        // une version encore plus récente réapparaît
        let newer = Offer {
            version: v("2.1.0"),
            notes: String::new(),
            page: release_page("v2.1.0"),
            files: None,
        };
        updater.inner.lock().unwrap().status = Status::Available(newer.clone());
        assert_eq!(updater.visible_offer(), Some(newer));
    }

    #[test]
    fn installer_name_matches_the_inno_setup_output() {
        assert_eq!(
            installer_name(&v("0.6.2")),
            "CarnetDeNotes-0.6.2-Windows-x64-Setup.exe"
        );
    }

    #[test]
    fn installer_runs_silently_and_relaunches() {
        for flag in [
            "/VERYSILENT",
            "/SUPPRESSMSGBOXES",
            "/NORESTART",
            "/RELAUNCH=1",
        ] {
            assert!(INSTALLER_ARGS.contains(&flag));
        }
    }

    /// Contrôle réseau réel (GitHub) : `cargo test -- --ignored`.
    #[test]
    #[ignore]
    fn live_check_against_github() {
        let r = check_for_update().expect("GitHub reachable");
        eprintln!("{r:?}");
    }

    #[test]
    fn a_marker_for_a_newer_version_means_the_install_failed() {
        let current = v("1.2.4");
        assert_eq!(marker_outcome("1.2.5", &current), Some(v("1.2.5")));
        assert_eq!(marker_outcome("1.2.5\n", &current), Some(v("1.2.5")));
        // installation réussie : la version qui tourne est celle visée
        assert_eq!(marker_outcome("1.2.4", &current), None);
        assert_eq!(marker_outcome("1.2.3", &current), None);
        assert_eq!(marker_outcome("garbage", &current), None);
        assert_eq!(marker_outcome("", &current), None);
    }

    #[test]
    fn only_our_release_pages_may_be_opened() {
        assert!(is_release_page(&release_page("v0.6.2")));
        for bad in [
            "https://github.com/jeremdevgit",
            "https://github.com/jeremdevgit/carnet-rust/releases/tag/",
            "https://github.com/jeremdevgit/carnet-rust/releases/tag/v1/../../x",
            "https://github.com/evil/carnet-rust/releases/tag/v1",
            "http://github.com/jeremdevgit/carnet-rust/releases/tag/v1",
            "https://github.com/jeremdevgit/carnet-rust/releases/tag/v1?x=1",
        ] {
            assert!(!is_release_page(bad), "{bad}");
        }
    }
}
