//! Keeping Friends of Duty up to date: what is released, what we have, and the note the updater is handed.
//!
//! The launcher does the asking and the fetching, because it has a window to show it in. The updater only moves
//! files that are already on the disk and already checked, so the one program that can break an installation never
//! touches the network.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Where releases are published. It can be pointed elsewhere for a trial run.
pub fn repository() -> String {
    std::env::var("FOD_UPDATE_REPO").unwrap_or_else(|_| "anarqz/FriendsOfDuty".to_string())
}

/// What we call ourselves when asking. It names the program and nothing about whoever is running it.
const AGENT: &str = concat!("friends-of-duty-launcher/", env!("CARGO_PKG_VERSION"));

/// How long an answer is kept before asking again. GitHub allows sixty questions an hour from one address, and a
/// houseful of Steam Decks shares one.
const KEEP: std::time::Duration = std::time::Duration::from_secs(6 * 60 * 60);

// ------------------------------------------------------------------ versions

/// A released version: three numbers, as in `v0.2.1`.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Default, Serialize, Deserialize)]
pub struct Version(pub u32, pub u32, pub u32);

impl Version {
    /// Reads `0.2.1` or `v0.2.1`. Anything after the three numbers, such as `-rc1`, makes it no version at all,
    /// so a trial release is never taken for a finished one.
    pub fn read(text: &str) -> Option<Self> {
        let text = text.trim().strip_prefix('v').unwrap_or(text.trim());
        let mut parts = text.split('.');
        let mut next = || parts.next()?.parse::<u32>().ok();
        let (a, b, c) = (next()?, next()?, next()?);
        parts.next().is_none().then_some(Self(a, b, c))
    }

    /// The one this program was built as.
    pub fn ours() -> Self {
        Self::read(env!("CARGO_PKG_VERSION")).unwrap_or_default()
    }
}

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.0, self.1, self.2)
    }
}

// ------------------------------------------------------------------ what is released

/// One file of a release.
#[derive(Clone, Serialize, Deserialize, Debug)]
pub struct Asset {
    pub name: String,
    pub url: String,
    /// The hash GitHub itself records. A file without one is never installed.
    pub sha256: Option<String>,
    #[serde(default)]
    pub size: u64,
}

/// A release, as far as we care about it.
#[derive(Clone, Serialize, Deserialize, Debug)]
pub struct Release {
    pub tag: String,
    pub version: Version,
    #[serde(default)]
    pub notes: String,
    pub assets: Vec<Asset>,
}

impl Release {
    pub fn asset(&self, name: &str) -> Option<&Asset> {
        self.assets.iter().find(|a| a.name == name)
    }

    /// Whether every file this machine needs is in it, with a hash.
    pub fn whole(&self) -> bool {
        wanted().iter().all(|n| self.asset(n).is_some_and(|a| a.sha256.is_some()))
    }
}

/// The files this build replaces when it updates itself.
pub fn wanted() -> &'static [&'static str] {
    #[cfg(windows)]
    {
        &["fod-launcher.exe", "fod-updater.exe", "fod-exporter.exe", "fod-game.exe"]
    }
    #[cfg(not(windows))]
    {
        if in_appimage() {
            &["FriendsOfDuty-x86_64.AppImage"]
        } else {
            &["fod-launcher", "fod-updater", "fod-exporter", "fod-game"]
        }
    }
}

/// The mods that come with the game, in `mods` beside its programs: each one's folder, and its library.
const MODS: [(&str, &str); 2] = if cfg!(windows) {
    [("infinity", "fod_infinity.dll"), ("united-offensive", "fod_uo.dll")]
} else {
    [("infinity", "libfod_infinity.so"), ("united-offensive", "libfod_uo.so")]
};
/// Beside a mod's library: the release it is of, and its SHA-256.
const STAMP: &str = "VERSION";
/// How a file ends that was moved aside, and one that is not in its place yet.
const ASIDE: &str = "old";
const NEW: &str = "new";

/// The libraries of those mods in `folder` that are not of this release. An update replaces the programs alone (0.1.2
/// knew no better), and a mod of another release would keep its player away from everybody who has this one.
pub fn old_mods(folder: &Path) -> Vec<PathBuf> {
    let ours = |lib: &Path| {
        let said = std::fs::read_to_string(lib.with_file_name(STAMP)).unwrap_or_default();
        said.split_whitespace().eq([Version::ours().to_string().as_str(), &hash(lib).unwrap_or_default()])
    };
    let all = MODS.iter().map(|(id, lib)| folder.join("mods").join(id).join(lib));
    all.filter(|lib| lib.is_file() && !ours(lib)).collect()
}

/// Fetches this release's own libraries for [`old_mods`] and puts them in place. Nothing is touched until all of them
/// are down and checked.
pub fn renew_mods(old: &[PathBuf], shop: &Path) -> Result<(), String> {
    renew_mods_from(&GITHUB, old, shop)
}

fn renew_mods_from(hub: &Hub, old: &[PathBuf], shop: &Path) -> Result<(), String> {
    let release = hub.ask(Some(&format!("v{}", Version::ours())))?;
    let mut down = Vec::new();
    for lib in old {
        let name = lib.file_name().unwrap_or_default().to_string_lossy();
        let asset = release.asset(&name).ok_or_else(|| format!("{name} is not in the release"))?;
        let here = shop.join("mods").join(&*name);
        hub.fetch(asset, &here)?;
        down.push((here, lib));
    }
    down.iter().try_for_each(|(from, lib)| put_mod(from, lib))
}

/// A game that starts meanwhile finds the old library or the new one, whole. One that runs keeps its own: where the
/// system does not let that be replaced, it is moved aside first.
fn put_mod(from: &Path, lib: &Path) -> Result<(), String> {
    let wrong = |e: std::io::Error| format!("{}: {e}", lib.display());
    let (new, aside) = (lib.with_extension(NEW), lib.with_extension(ASIDE));
    std::fs::copy(from, &new).map_err(wrong)?;
    if std::fs::rename(&new, lib).is_err() {
        let _ = std::fs::remove_file(&aside);
        let put = std::fs::rename(lib, &aside).and_then(|()| {
            std::fs::rename(&new, lib).inspect_err(|_| {
                let _ = std::fs::rename(&aside, lib);
            })
        });
        let _ = std::fs::remove_file(if put.is_ok() { &aside } else { &new });
        put.map_err(wrong)?;
    }
    let _ = std::fs::remove_file(from);
    std::fs::write(lib.with_file_name(STAMP), format!("{} {}\n", Version::ours(), hash(lib)?)).map_err(wrong)
}

/// What an update left behind in `folder`, beside the programs and the mods' libraries, since it was in use.
pub fn leftovers(folder: &Path) -> Vec<PathBuf> {
    let mods = MODS.iter().map(|(id, _)| (folder.join("mods").join(id), &[ASIDE, NEW][..]));
    let places = std::iter::once((folder.to_path_buf(), &[ASIDE][..])).chain(mods);
    let left = places.flat_map(|(place, ends)| {
        let files = std::fs::read_dir(place).into_iter().flatten().flatten().map(|e| e.path());
        files.filter(move |f| f.extension().is_some_and(|e| ends.iter().any(|end| e == *end)))
    });
    left.collect()
}
/// Whether this is the one-file Linux build, which is replaced whole.
pub fn in_appimage() -> bool {
    std::env::var_os("APPIMAGE").is_some()
}

// ------------------------------------------------------------------ asking

/// Asks what the newest release is. `None` means there is nothing newer than what we have.
pub fn newer_than(ours: Version, keep_in: Option<&Path>) -> Result<Option<Release>, String> {
    let release = latest(keep_in)?;
    Ok((release.version > ours).then_some(release))
}

/// The newest finished release, from an answer kept earlier if it is still fresh.
pub fn latest(keep_in: Option<&Path>) -> Result<Release, String> {
    let kept = keep_in.map(|f| f.join("latest.json"));
    if let Some(path) = &kept
        && let Ok(when) = std::fs::metadata(path).and_then(|m| m.modified())
        && when.elapsed().is_ok_and(|since| since < KEEP)
        && let Ok(text) = std::fs::read_to_string(path)
        && let Ok(release) = serde_json::from_str::<Release>(&text)
    {
        return Ok(release);
    }
    let release = GITHUB.ask(None)?;
    if let Some(path) = &kept
        && let Ok(text) = serde_json::to_string(&release)
    {
        if let Some(folder) = path.parent() {
            let _ = std::fs::create_dir_all(folder);
        }
        let _ = std::fs::write(path, text);
    }
    Ok(release)
}

/// Where GitHub answers: its interface, its pages, and how it may be spoken to. A test has one of its own.
struct Hub {
    api: String,
    web: String,
    proto: &'static str,
}

static GITHUB: std::sync::LazyLock<Hub> = std::sync::LazyLock::new(|| Hub {
    api: "https://api.github.com".into(),
    web: "https://github.com".into(),
    proto: "=https",
});
impl Hub {
    /// Asks GitHub for the newest release, or for the one with this tag, and if it will not answer, reads the release's
    /// own page instead.
    fn ask(&self, tag: Option<&str>) -> Result<Release, String> {
        let repo = repository();
        let which = tag.map_or_else(|| "latest".to_string(), |t| format!("tags/{t}"));
        let url = format!("{}/repos/{repo}/releases/{which}", self.api);
        match self.get(&url, &["-H", "Accept: application/vnd.github+json"]) {
            Ok((200, body)) => from_api(&body),
            // Sixty questions an hour are allowed from one address, and a house of Steam Decks shares one.
            Ok((403 | 429, _)) => self.read_page(&repo, tag),
            Ok((404, _)) => Err("there is no such release".into()),
            Ok((code, _)) => Err(format!("GitHub answered {code}")),
            Err(e) => Err(e),
        }
    }

    /// Reads the list of files from the release's own page, which says the same hashes and is not rationed.
    fn read_page(&self, repo: &str, tag: Option<&str>) -> Result<Release, String> {
        let tag = match tag {
            Some(t) => t.to_string(),
            None => {
                // Where "latest" leads tells us the tag without asking the interface.
                let (_, head) = self.get(&format!("{}/{repo}/releases/latest", self.web), &["-I"])?;
                tag_in(&head).ok_or("GitHub would not say which release is the newest")?
            }
        };
        let version = Version::read(&tag).ok_or_else(|| format!("{tag} is not a version we understand"))?;
        let (code, page) = self.get(&format!("{}/{repo}/releases/expanded_assets/{tag}", self.web), &[])?;
        if code != 200 {
            return Err(format!("the release's own page answered {code}"));
        }
        let mut assets = Vec::new();
        // Each file is a link, and its hash is written beside it as "sha256:...".
        for piece in page.split("href=\"").skip(1) {
            let Some(href) = piece.split('"').next() else { continue };
            if !href.contains("/releases/download/") {
                continue;
            }
            let Some(name) = href.rsplit('/').next().map(str::to_string) else { continue };
            let rest = piece.split("href=\"").next().unwrap_or("");
            let sha256 = rest
                .split("sha256:")
                .nth(1)
                .map(|t| t.chars().take_while(char::is_ascii_hexdigit).collect::<String>())
                .filter(|h| h.len() == 64);
            assets.push(Asset { name, url: format!("{}{href}", self.web), sha256, size: 0 });
        }
        Ok(Release { tag, version, notes: String::new(), assets })
    }

    /// Fetches something, giving what the server said and what it sent.
    fn get(&self, url: &str, more: &[&str]) -> Result<(u16, String), String> {
        let out = std::process::Command::new(curl())
            .args(["-sS", "-L", "--proto", self.proto, "--tlsv1.2", "--max-time", "30", "-A", AGENT])
            .args(more)
            .args(["-w", "\n%{http_code}", url])
            .output()
            .map_err(|e| format!("this system cannot reach the network: {e}"))?;
        if !out.status.success() {
            return Err(format!("could not ask GitHub: {}", String::from_utf8_lossy(&out.stderr).trim()));
        }
        let said = String::from_utf8_lossy(&out.stdout);
        let (body, code) = said.rsplit_once('\n').ok_or("the answer made no sense")?;
        Ok((code.trim().parse().unwrap_or(0), body.to_string()))
    }

    /// Fetches a file and makes sure it is the one that was promised.
    fn fetch(&self, asset: &Asset, to: &Path) -> Result<(), String> {
        let expect =
            asset.sha256.as_deref().ok_or_else(|| format!("{} has no hash, so it is not installed", asset.name))?;
        if let Some(folder) = to.parent() {
            std::fs::create_dir_all(folder).map_err(|e| format!("{}: {e}", folder.display()))?;
        }
        let part = to.with_extension("part");
        let out = std::process::Command::new(curl())
            .args(["-sS", "-L", "--proto", self.proto, "--tlsv1.2", "-A", AGENT, "-o"])
            .arg(&part)
            .args(["--", &asset.url])
            .output()
            .map_err(|e| format!("this system cannot reach the network: {e}"))?;
        if !out.status.success() {
            let _ = std::fs::remove_file(&part);
            return Err(format!("{} would not come down: {}", asset.name, String::from_utf8_lossy(&out.stderr).trim()));
        }
        let got = hash(&part)?;
        if !got.eq_ignore_ascii_case(expect) {
            let _ = std::fs::remove_file(&part);
            return Err(format!("{} is not the file that was promised", asset.name));
        }
        std::fs::rename(&part, to).map_err(|e| format!("{}: {e}", to.display()))
    }
}

/// Fetches a file and makes sure it is the one that was promised.
pub fn fetch(asset: &Asset, to: &Path) -> Result<(), String> {
    GITHUB.fetch(asset, to)
}

/// Reads the answer GitHub's own interface gives.
fn from_api(body: &str) -> Result<Release, String> {
    let v: serde_json::Value = serde_json::from_str(body).map_err(|e| e.to_string())?;
    if v["draft"].as_bool() == Some(true) || v["prerelease"].as_bool() == Some(true) {
        return Err("the newest release is not finished".into());
    }
    let tag = v["tag_name"].as_str().ok_or("that release has no tag")?.to_string();
    let version = Version::read(&tag).ok_or_else(|| format!("{tag} is not a version we understand"))?;
    let assets = v["assets"]
        .as_array()
        .map(|list| {
            list.iter()
                .filter_map(|a| {
                    Some(Asset {
                        name: a["name"].as_str()?.to_string(),
                        url: a["browser_download_url"].as_str()?.to_string(),
                        sha256: a["digest"].as_str().and_then(|d| d.strip_prefix("sha256:")).map(str::to_string),
                        size: a["size"].as_u64().unwrap_or(0),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(Release { tag, version, notes: v["body"].as_str().unwrap_or_default().to_string(), assets })
}

/// The tag that "latest" led to. A repository that was moved leads to its new place first, which names no tag.
fn tag_in(head: &str) -> Option<String> {
    let places = head.lines().filter_map(|l| l.split_once(':')).filter(|(k, _)| k.eq_ignore_ascii_case("location"));
    places.rev().find_map(|(_, to)| to.trim().split_once("/releases/tag/")).map(|(_, tag)| tag.to_string())
}

/// The hash of a file, as sixty-four letters.
pub fn hash(path: &Path) -> Result<String, String> {
    use sha2::{Digest, Sha256};
    let mut file = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut sum = Sha256::new();
    std::io::copy(&mut file, &mut sum).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(sum.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

fn curl() -> &'static str {
    "curl"
}

// ------------------------------------------------------------------ where we live

/// The program being updated: the one file on Linux, else the folder the programs sit in.
pub fn ours() -> Result<PathBuf, String> {
    if let Some(one) = std::env::var_os("APPIMAGE") {
        return Ok(PathBuf::from(one));
    }
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    me.parent().map(Path::to_path_buf).ok_or_else(|| "the launcher is nowhere".into())
}

/// Why this copy cannot replace itself, if it cannot. Somewhere the system owns is left well alone.
pub fn why_not() -> Option<String> {
    let place = match ours() {
        Ok(p) => p,
        Err(e) => return Some(e),
    };
    let folder = if place.is_dir() { place.clone() } else { place.parent()?.to_path_buf() };
    for owned in ["/usr", "/opt", "/nix", "/app"] {
        if folder.starts_with(owned) {
            return Some(format!("it was installed in {owned}, which the system looks after"));
        }
    }
    if std::env::var_os("container").is_some() || std::env::var_os("FLATPAK_ID").is_some() {
        return Some("it is packaged, so its own packager updates it".into());
    }
    // The Infinity Launcher and Recomp Launcher install a release they chose, put their manifest beside it, and say so
    // to what they start: an update of our own would fight theirs.
    if std::env::var("RECOMPLAUNCHER").as_deref() == Ok("1") || folder.join("recomplauncher.json").is_file() {
        return Some("the launcher it was installed with updates it".into());
    }
    let test = folder.join(".fod-can-write");
    match std::fs::write(&test, b"") {
        Ok(()) => {
            let _ = std::fs::remove_file(&test);
            None
        }
        Err(e) => Some(format!("{} cannot be written to: {e}", folder.display())),
    }
}

/// Where downloads and notes are kept while an update is going on.
pub fn workshop() -> Option<PathBuf> {
    let folder = if cfg!(windows) {
        PathBuf::from(std::env::var_os("LOCALAPPDATA")?)
    } else if let Some(x) = std::env::var_os("XDG_DATA_HOME").filter(|x| !x.is_empty()) {
        PathBuf::from(x)
    } else {
        PathBuf::from(std::env::var_os("HOME")?).join(".local").join("share")
    };
    Some(folder.join("friends-of-duty").join("updates"))
}

// ------------------------------------------------------------------ the note the updater is handed

/// One file to put in place.
#[derive(Clone, Serialize, Deserialize, Debug)]
pub struct Move {
    pub from: PathBuf,
    pub to: PathBuf,
}

/// What the launcher asks the updater to do. Everything in it is already on the disk and already checked.
#[derive(Clone, Serialize, Deserialize, Debug)]
pub struct Job {
    #[serde(default = "one")]
    pub v: u32,
    /// The launcher, which must be gone before anything is moved.
    pub pid: u32,
    /// Nothing may be put outside this.
    pub root: PathBuf,
    pub files: Vec<Move>,
    /// What to start again afterwards, and with what.
    pub relaunch: Option<PathBuf>,
    #[serde(default)]
    pub arguments: Vec<String>,
    pub from: String,
    pub to: String,
}

const fn one() -> u32 {
    1
}

/// How it went, left for the launcher to find when it starts again.
#[derive(Clone, Serialize, Deserialize, Debug)]
pub struct Result_ {
    pub ok: bool,
    pub to: String,
    pub text: String,
}

impl Job {
    pub fn read(path: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let job: Self = serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
        if job.v != 1 {
            return Err(format!("this note was written for a newer updater (v{})", job.v));
        }
        job.sound()?;
        Ok(job)
    }

    pub fn write(&self, path: &Path) -> Result<(), String> {
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder).map_err(|e| format!("{}: {e}", folder.display()))?;
        }
        let text = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        std::fs::write(path, text).map_err(|e| format!("{}: {e}", path.display()))
    }

    /// Refuses the whole note if any file would land outside the folder it names, however the path is written.
    pub fn sound(&self) -> Result<(), String> {
        if self.files.is_empty() {
            return Err("there is nothing to put in place".into());
        }
        let root = self.root.canonicalize().unwrap_or_else(|_| self.root.clone());
        for m in &self.files {
            let to = m.to.parent().map_or_else(|| m.to.clone(), |f| f.canonicalize().unwrap_or_else(|_| f.into()));
            if !to.starts_with(&root) {
                return Err(format!("{} is outside {}", m.to.display(), root.display()));
            }
            if m.to.file_name().is_none() {
                return Err(format!("{} is not a file", m.to.display()));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_read_and_compare() {
        assert_eq!(Version::read("v1.2.3"), Some(Version(1, 2, 3)));
        assert_eq!(Version::read("0.1.0"), Some(Version(0, 1, 0)));
        assert_eq!(Version::read("1.2"), None);
        assert_eq!(Version::read("1.2.3.4"), None);
        assert_eq!(Version::read("v0.2.0-rc1"), None, "a trial release is not a finished one");
        assert!(Version(0, 2, 0) > Version(0, 1, 9));
        assert!(Version(1, 0, 0) > Version(0, 99, 99));
        assert_eq!(Version(0, 1, 0).to_string(), "0.1.0");
    }

    #[test]
    fn an_answer_from_github_is_understood() {
        let body = r#"{"tag_name":"v0.2.0","draft":false,"prerelease":false,"body":"notes here","assets":[
            {"name":"fod-launcher.exe","browser_download_url":"https://e/x","digest":"sha256:ab12","size":44},
            {"name":"nohash","browser_download_url":"https://e/y","size":1}]}"#;
        let r = from_api(body).expect("read");
        assert_eq!((r.tag.as_str(), r.version), ("v0.2.0", Version(0, 2, 0)));
        assert_eq!(r.notes, "notes here");
        assert_eq!(r.asset("fod-launcher.exe").and_then(|a| a.sha256.clone()), Some("ab12".into()));
        assert_eq!(r.asset("nohash").and_then(|a| a.sha256.clone()), None, "no hash is kept as none");
    }

    #[test]
    fn the_newest_release_is_found_wherever_the_repository_went() {
        let head = "HTTP/1.1 301 Moved Permanently\r\nLocation: https://github.com/new/Name/releases/latest\r\n\r\n\
            HTTP/1.1 302 Found\r\nlocation: https://github.com/new/Name/releases/tag/v0.2.1\r\n\r\nHTTP/1.1 200 OK\r\n";
        assert_eq!(tag_in(head).as_deref(), Some("v0.2.1"));
        assert_eq!(
            tag_in("HTTP/1.1 302 Found\r\nLocation: https://github.com/new/Name/releases\r\n"),
            None,
            "none yet"
        );
    }

    #[test]
    fn a_mod_of_another_release_is_told_by_its_stamp() {
        let folder = tempfile::tempdir().expect("a folder");
        let at = folder.path();
        assert!(old_mods(at).is_empty(), "no mods, nothing to renew");
        let libs: Vec<_> = MODS.iter().map(|(id, lib)| at.join("mods").join(id).join(lib)).collect();
        for lib in &libs {
            std::fs::create_dir_all(lib.parent().unwrap()).expect("made");
            std::fs::write(lib, b"of 0.1.2, with no stamp").expect("written");
        }
        assert_eq!(old_mods(at), libs);
        let new = at.join("new");
        std::fs::write(&new, b"of this one").expect("written");
        put_mod(&new, &libs[0]).expect("put in place");
        assert_eq!((std::fs::read(&libs[0]).unwrap(), new.exists()), (b"of this one".to_vec(), false));
        assert_eq!(std::fs::read_dir(libs[0].parent().unwrap()).unwrap().count(), 2, "the library and its stamp");
        assert_eq!(old_mods(at), libs[1..]);
        // The files of an older release, put back by hand over these, leave the stamp behind.
        std::fs::write(&libs[0], b"of 0.1.2, with no stamp").expect("written");
        assert_eq!(old_mods(at), libs);
        // Nothing to put in place: the old one stays.
        assert!(put_mod(&at.join("gone"), &libs[0]).is_err());
        assert_eq!(std::fs::read(&libs[0]).unwrap(), b"of 0.1.2, with no stamp");
    }

    /// Windows holds on to a library while a game has it, as it does to a program that runs.
    #[cfg(windows)]
    #[test]
    fn a_mod_in_use_is_renewed_too() {
        use std::process::Stdio;
        let (folder, old) = left_by_the_old_updater();
        let system = PathBuf::from(std::env::var_os("SystemRoot").expect("Windows is somewhere"));
        std::fs::copy(system.join("System32").join("cmd.exe"), &old[0]).expect("copied");
        // It waits for what it is told, and is told nothing.
        let mut c = std::process::Command::new(&old[0]);
        let mut game = c.stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().expect("started");
        let new = folder.path().join("new");
        std::fs::write(&new, NEWS[0]).expect("written");
        let put = put_mod(&new, &old[0]);
        let runs = matches!(game.try_wait(), Ok(None));
        let left = leftovers(folder.path());
        game.kill().and_then(|()| game.wait()).expect("ended");
        put.expect("put in place");
        assert!(runs, "it was in use");
        assert_eq!(std::fs::read(&old[0]).expect("read"), NEWS[0]);
        assert_eq!(left, [old[0].with_extension(ASIDE)], "what it still had is cleared away at the next start");
        assert_eq!(old_mods(folder.path()), old[1..]);
    }
    #[test]
    fn what_an_update_leaves_is_found_beside_the_mods_too() {
        let folder = tempfile::tempdir().expect("a folder");
        let at = folder.path();
        let infinity = at.join("mods").join("infinity");
        std::fs::create_dir_all(&infinity).expect("made");
        let left = [at.join("fod-game.old"), infinity.join("fod_infinity.new"), infinity.join("fod_infinity.old")];
        let kept = [at.join("fod-game"), at.join("mine.new"), infinity.join("mod.json"), infinity.join(STAMP)];
        for f in left.iter().chain(&kept) {
            std::fs::write(f, b"").expect("written");
        }
        let mut found = leftovers(at);
        found.sort();
        assert_eq!(found, left);
    }

    /// What the stand-in answers to a path: the status, and what it sends.
    type Answers = std::collections::HashMap<String, (u16, Vec<u8>)>;

    /// GitHub on this computer alone: it knows this release, with these files.
    fn stand_in(files: &[(&str, &[u8])], change: impl FnOnce(&mut Answers)) -> Hub {
        use std::io::{BufRead, BufReader, Write};
        let l = std::net::TcpListener::bind("127.0.0.1:0").expect("a port");
        let base = format!("http://{}", l.local_addr().unwrap());
        let (repo, tag) = (repository(), format!("v{}", Version::ours()));
        let mut answers = Answers::new();
        let (mut listed, mut page) = (Vec::new(), String::new());
        for (name, holds) in files {
            let path = format!("/{repo}/releases/download/{tag}/{name}");
            let sha = sum(holds);
            listed.push(serde_json::json!({"name": name, "browser_download_url": format!("{base}{path}"),
                "digest": format!("sha256:{sha}"), "size": holds.len()}));
            page += &format!("<li><a href=\"{path}\">{name}</a><span>sha256:{sha}</span></li>");
            answers.insert(path, (200, holds.to_vec()));
        }
        let release = serde_json::json!({"tag_name": tag, "draft": false, "prerelease": false, "assets": listed});
        answers.insert(format!("/repos/{repo}/releases/tags/{tag}"), (200, release.to_string().into()));
        answers.insert(format!("/{repo}/releases/expanded_assets/{tag}"), (200, page.into()));
        change(&mut answers);
        std::thread::spawn(move || {
            for mut stream in l.incoming().flatten() {
                let mut lines = BufReader::new(stream.try_clone().unwrap()).lines().map_while(Result::ok);
                let asked = lines.next().unwrap_or_default();
                lines.take_while(|l| !l.is_empty()).for_each(drop);
                let path = asked.split(' ').nth(1).unwrap_or_default();
                let (status, body) = answers.get(path).cloned().unwrap_or((404, b"{}".to_vec()));
                let head =
                    format!("HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = stream.write_all(head.as_bytes()).and_then(|()| stream.write_all(&body));
            }
        });
        Hub { api: base.clone(), web: base, proto: "=http" }
    }

    fn sum(holds: &[u8]) -> String {
        let folder = tempfile::tempdir().expect("a folder");
        std::fs::write(folder.path().join("a"), holds).expect("written");
        hash(&folder.path().join("a")).expect("hashed")
    }

    /// An installation that 0.1.2's updater left: this release's programs, and 0.1.2's mods.
    fn left_by_the_old_updater() -> (tempfile::TempDir, Vec<PathBuf>) {
        let folder = tempfile::tempdir().expect("a folder");
        for (id, lib) in MODS {
            let place = folder.path().join("mods").join(id);
            std::fs::create_dir_all(&place).expect("made");
            std::fs::write(place.join(lib), b"0.1.2's").expect("written");
        }
        let old = old_mods(folder.path());
        assert_eq!(old.len(), MODS.len());
        (folder, old)
    }

    const NEWS: [&[u8]; 2] = [b"this release's infinity", b"this release's united offensive"];

    #[test]
    fn mods_are_renewed_from_the_release() {
        let files = [(MODS[0].1, NEWS[0]), (MODS[1].1, NEWS[1])];
        let rationed = |a: &mut Answers| {
            a.iter_mut().filter(|(path, _)| path.starts_with("/repos/")).for_each(|(_, v)| v.0 = 403);
        };
        // As GitHub's interface tells it, and from the release's page once the hour's questions are used up.
        for hub in [stand_in(&files, |_| {}), stand_in(&files, rationed)] {
            let (folder, old) = left_by_the_old_updater();
            renew_mods_from(&hub, &old, &folder.path().join("shop")).expect("renewed");
            for (lib, holds) in old.iter().zip(NEWS) {
                assert_eq!(std::fs::read(lib).expect("read"), holds);
                assert_eq!(std::fs::read_dir(lib.parent().unwrap()).unwrap().count(), 2, "the library and its stamp");
            }
            assert!(old_mods(folder.path()).is_empty(), "nothing is fetched again at the next start");
        }
    }

    #[test]
    fn mods_stay_whole_when_the_release_cannot_be_had() {
        let files = [(MODS[0].1, NEWS[0]), (MODS[1].1, NEWS[1])];
        let other = |a: &mut Answers| {
            a.iter_mut().filter(|(path, _)| path.ends_with(MODS[1].1)).for_each(|(_, v)| v.1 = b"another".to_vec());
        };
        let gone = |a: &mut Answers| a.retain(|path, _| !path.ends_with(MODS[1].1));
        let nobody = Hub { api: "http://127.0.0.1:9".into(), web: "http://127.0.0.1:9".into(), proto: "=http" };
        for (hub, why) in [
            (stand_in(&files[..1], |_| {}), "is not in the release"),
            (stand_in(&files, other), "is not the file that was promised"),
            (stand_in(&files, gone), "is not the file that was promised"),
            (stand_in(&files, Answers::clear), "no such release"),
            (nobody, "could not ask GitHub"),
        ] {
            let (folder, old) = left_by_the_old_updater();
            let said = renew_mods_from(&hub, &old, &folder.path().join("shop")).expect_err(why);
            assert!(said.contains(why), "{said}");
            for lib in &old {
                assert_eq!(std::fs::read(lib).expect("read"), b"0.1.2's", "{why}: not one of them is touched");
            }
            assert_eq!(old_mods(folder.path()), old, "{why}: the next start tries again");
        }
    }
    #[test]
    fn a_release_that_is_not_finished_is_not_offered() {
        let draft = r#"{"tag_name":"v9.9.9","draft":true,"assets":[]}"#;
        assert!(from_api(draft).is_err());
        let early = r#"{"tag_name":"v9.9.9","draft":false,"prerelease":true,"assets":[]}"#;
        assert!(from_api(early).is_err());
    }

    #[test]
    fn a_release_is_whole_only_when_every_file_has_a_hash() {
        let with = |names: &[&str], hashed: bool| Release {
            tag: "v1.0.0".into(),
            version: Version(1, 0, 0),
            notes: String::new(),
            assets: names
                .iter()
                .map(|n| Asset {
                    name: (*n).to_string(),
                    url: "https://e".into(),
                    sha256: hashed.then(|| "a".repeat(64)),
                    size: 1,
                })
                .collect(),
        };
        assert!(with(wanted(), true).whole());
        assert!(!with(wanted(), false).whole(), "without hashes it is not installed");
        assert!(!with(&[], true).whole());
    }

    #[test]
    fn a_note_that_would_write_outside_its_folder_is_refused() {
        let folder = tempfile::tempdir().expect("a folder");
        let root = folder.path().to_path_buf();
        let good = Job {
            v: 1,
            pid: 1,
            root: root.clone(),
            files: vec![Move { from: root.join("new"), to: root.join("fod-launcher") }],
            relaunch: None,
            arguments: Vec::new(),
            from: "0.1.0".into(),
            to: "0.2.0".into(),
        };
        assert!(good.sound().is_ok());
        let out =
            Job { files: vec![Move { from: root.join("new"), to: root.join("..").join("elsewhere") }], ..good.clone() };
        assert!(out.sound().is_err(), "climbing out of the folder is refused");
        let empty = Job { files: Vec::new(), ..good.clone() };
        assert!(empty.sound().is_err());
    }

    #[test]
    fn a_note_is_written_and_read_back() {
        let folder = tempfile::tempdir().expect("a folder");
        let root = folder.path().to_path_buf();
        let job = Job {
            v: 1,
            pid: 42,
            root: root.clone(),
            files: vec![Move { from: root.join("staged"), to: root.join("fod-launcher") }],
            relaunch: Some(root.join("fod-launcher")),
            arguments: vec!["--play".into()],
            from: "0.1.0".into(),
            to: "0.2.0".into(),
        };
        let path = root.join("job.json");
        job.write(&path).expect("written");
        let back = Job::read(&path).expect("read");
        assert_eq!((back.pid, back.files.len(), back.arguments.len()), (42, 1, 1));
        assert_eq!(back.to, "0.2.0");
    }

    #[test]
    fn a_note_from_a_newer_updater_is_refused_rather_than_guessed_at() {
        let folder = tempfile::tempdir().expect("a folder");
        let path = folder.path().join("job.json");
        std::fs::write(&path, r#"{"v":99,"pid":1,"root":"/","files":[],"from":"0","to":"1"}"#).expect("written");
        let said = Job::read(&path).expect_err("refused");
        assert!(said.contains("newer"), "{said}");
    }

    #[test]
    fn a_file_is_hashed_the_way_the_world_hashes_it() {
        let folder = tempfile::tempdir().expect("a folder");
        let path = folder.path().join("a");
        std::fs::write(&path, b"abc").expect("written");
        // The hash of "abc", which every implementation agrees on.
        assert_eq!(hash(&path).expect("hashed"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }

    #[test]
    fn the_files_we_replace_are_named_for_this_build() {
        let names = wanted();
        assert!(!names.is_empty());
        assert!(names.iter().any(|n| n.contains("launcher")), "{names:?}");
        if cfg!(windows) {
            assert!(names.iter().all(|n| n.ends_with(".exe")), "{names:?}");
        }
    }
}
