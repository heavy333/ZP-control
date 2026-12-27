//! Windows Setup builds only. The portable executable has no update client.
use crate::core::Core;
use anyhow::{ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use reqwest::{blocking::Client, redirect::Policy, Url};
use ring::signature::{UnparsedPublicKey, ED25519};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    os::windows::{
        fs::OpenOptionsExt,
        io::{FromRawHandle, OwnedHandle},
    },
    path::Path,
    process::Command,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread,
    time::Duration,
};
use winreg::{
    enums::{HKEY_CURRENT_USER, KEY_READ, KEY_WOW64_64KEY},
    RegKey,
};

const RELEASES: &str = "https://github.com/heavy333/ZP-control/releases";
const PUBLIC_KEY: &str = "TRGTbJGvLfNm2M8fC9oqvXViAdlQwkdN0ATCYbieL0M=";
const CURRENT: &str = env!("CARGO_PKG_VERSION");
const MAX_JSON: u64 = 4096;
const MAX_INSTALLER: u64 = 256 * 1024 * 1024;
const UNINSTALL: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Uninstall\ZPControl.Windows.x64_is1";

#[derive(Deserialize, Debug)]
#[serde(deny_unknown_fields)]
struct Manifest {
    version: String,
    size: u64,
    sha256: String,
    signature: String,
}

fn version(s: &str) -> Result<[u16; 3]> {
    let mut numbers = [0; 3];
    let mut fields = s.split('.');
    for number in &mut numbers {
        let field = fields.next().context("Incomplete version")?;
        *number = field.parse()?;
        ensure!(field == number.to_string(), "Invalid version");
    }
    ensure!(fields.next().is_none(), "Unexpected version suffix");
    Ok(numbers)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

impl Manifest {
    fn copy_verified(
        &self,
        mut input: impl Read,
        mut output: impl Write,
        mut active: impl FnMut(u64) -> bool,
    ) -> Result<()> {
        let mut bytes = 0;
        let mut hash = Sha256::new();
        let mut block = [0; 65536];
        loop {
            let count = input.read(&mut block)?;
            if count == 0 {
                break;
            }
            bytes += count as u64;
            ensure!(bytes <= self.size, "Oversized installer");
            ensure!(active(bytes), "Update canceled");
            hash.update(&block[..count]);
            output.write_all(&block[..count])?;
        }
        ensure!(
            bytes == self.size && hex(&hash.finalize()) == self.sha256,
            "Incomplete or invalid update"
        );
        Ok(())
    }

    fn message(&self) -> String {
        format!(
            "ZP-control/windows-x64/setup\n{}\n{}\n{}\n",
            self.version, self.size, self.sha256
        )
    }

    fn from_signed(bytes: &[u8], key: &[u8]) -> Result<Self> {
        ensure!(bytes.len() <= MAX_JSON as usize, "Oversized manifest");
        let m: Self = serde_json::from_slice(bytes)?;
        version(&m.version)?;
        ensure!((1..=MAX_INSTALLER).contains(&m.size), "Invalid size");
        ensure!(
            m.sha256.len() == 64
                && m.sha256
                    .bytes()
                    .all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f')),
            "Invalid checksum"
        );
        UnparsedPublicKey::new(&ED25519, key)
            .verify(m.message().as_bytes(), &STANDARD.decode(&m.signature)?)
            .map_err(|_| anyhow::anyhow!("Invalid release signature"))?;
        Ok(m)
    }

    fn newer(&self, current: &str) -> Result<bool> {
        Ok(version(&self.version)? > version(current)?)
    }

    fn url(&self) -> String {
        format!("{RELEASES}/download/v{}/ZP-control-Setup.exe", self.version)
    }

    // Keep an open read-only handle through CreateProcess. Do not share writes or deletion.
    fn verified_file(&self, path: &Path) -> Result<File> {
        let mut file = OpenOptions::new().read(true).share_mode(1).open(path)?;
        ensure!(file.metadata()?.len() == self.size, "Wrong installer size");
        self.copy_verified(&mut file, std::io::sink(), |_| true)?;
        Ok(file)
    }
}

fn read_manifest(mut input: impl Read) -> Result<(Manifest, Vec<u8>)> {
    let mut bytes = Vec::new();
    input.by_ref().take(MAX_JSON + 1).read_to_end(&mut bytes)?;
    let manifest = Manifest::from_signed(&bytes, &STANDARD.decode(PUBLIC_KEY)?)?;
    Ok((manifest, bytes))
}

// Offline release check. This path can only verify, never install or launch anything.
pub fn verify(manifest: &Path, setup: &Path) -> Result<()> {
    read_manifest(File::open(manifest)?)?
        .0
        .verified_file(setup)?;
    Ok(())
}

fn trusted(url: &Url) -> bool {
    url.scheme() == "https"
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && matches!(
            url.host_str(),
            Some(
                "github.com"
                    | "release-assets.githubusercontent.com"
                    | "objects.githubusercontent.com"
            )
        )
}

fn client() -> Result<Client> {
    // Separate from the authenticated Zipline client. Never send a user's server or token.
    Ok(Client::builder()
        .user_agent(concat!("ZP-control/", env!("CARGO_PKG_VERSION")))
        .https_only(true)
        .connect_timeout(Duration::from_secs(4))
        .timeout(Duration::from_secs(600))
        .redirect(Policy::custom(|attempt| {
            if attempt.previous().len() < 5 && trusted(attempt.url()) {
                attempt.follow()
            } else {
                attempt.error("Unexpected release redirect")
            }
        }))
        .build()?)
}

fn registered(dir: &Path) -> bool {
    let Ok(key) = RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey_with_flags(UNINSTALL, KEY_READ | KEY_WOW64_64KEY)
    else {
        return false;
    };
    let Ok(location) = key.get_value::<String, _>("InstallLocation") else {
        return false;
    };
    let Ok(installed) = key.get_value::<String, _>("DisplayVersion") else {
        return false;
    };
    installed == CURRENT
        && matches!((fs::canonicalize(location), fs::canonicalize(dir)),
        (Ok(registered), Ok(current)) if registered == current)
}

// Inno Setup checks this before replacing files. Keep the handle until process exit.
pub fn running_guard() -> Result<OwnedHandle> {
    use windows_sys::Win32::System::Threading::{CreateMutexW, OpenMutexW};
    let name = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<_>>();
    unsafe {
        let handle = CreateMutexW(
            std::ptr::null(),
            0,
            name(r"Local\ZPControl.Running.x64").as_ptr(),
        );
        ensure!(
            !handle.is_null(),
            "Could not register ZP control as running."
        );
        let guard = OwnedHandle::from_raw_handle(handle);
        // The optional first launch can overlap the last moments of Setup.
        let setup_name = name(r"Local\ZPControl.Setup.x64");
        for _ in 0..50 {
            let setup = OpenMutexW(0x00100000, 0, setup_name.as_ptr());
            if setup.is_null() {
                return Ok(guard);
            }
            drop(OwnedHandle::from_raw_handle(setup));
            thread::sleep(Duration::from_millis(100));
        }
        anyhow::bail!("Setup is updating ZP control. Please try again in a moment.")
    }
}

fn enabled(core: &Core) -> bool {
    core.data.lock().settings["autoUpdate"] == true
}

fn publish_file(path: &Path, write: impl FnOnce(&mut File) -> Result<()>) -> Result<()> {
    let part = path.with_extension("part");
    let _ = fs::remove_file(&part);
    let mut file = crate::media::unique_file(&part)?;
    let temp = crate::media::Temp(part);
    let saved = write(&mut file).and_then(|_| file.sync_all().map_err(Into::into));
    drop(file);
    saved?;
    fs::rename(&temp.0, path)?;
    Ok(())
}

fn download(
    manifest: &Manifest,
    input: impl Read,
    path: &Path,
    active: impl FnMut(u64) -> bool,
) -> Result<()> {
    publish_file(path, |file| manifest.copy_verified(input, file, active))
}

fn check(core: &Core, dir: &Path, canceled: &AtomicBool) -> Result<bool> {
    let active = || {
        !canceled.load(Ordering::Acquire) && !core.closing.load(Ordering::Acquire) && enabled(core)
    };
    ensure!(active(), "Update canceled");
    let client = client()?;
    let response = client
        .get(format!("{RELEASES}/latest/download/update.json"))
        .timeout(Duration::from_secs(5))
        .send()?
        .error_for_status()?;
    let (manifest, receipt) = read_manifest(response)?;
    ensure!(active(), "Update canceled");
    if !manifest.newer(CURRENT)? {
        clean(dir);
        return Ok(false);
    }
    let setup = dir.join("ZP-control-Setup.exe");
    fs::create_dir_all(dir)?;
    if manifest.verified_file(&setup).is_err() {
        let mut last = None;
        let mut progress = |written: u64| {
            if !active() {
                return false;
            }
            let percent = written * 100 / manifest.size;
            if last != Some(percent) {
                last = Some(percent);
                (core.event)(
                    "startupProgress",
                    json!({"phase":"download","version":manifest.version,"percent":percent}),
                );
            }
            true
        };
        ensure!(progress(0), "Update canceled");
        let response = client.get(manifest.url()).send()?.error_for_status()?;
        download(&manifest, response, &setup, progress)?;
    }
    ensure!(active(), "Update canceled");
    publish_file(&dir.join("update.json"), |file| {
        Ok(file.write_all(&receipt)?)
    })?;
    Ok(true)
}

fn pending(dir: &Path) -> Result<Manifest> {
    let manifest = read_manifest(File::open(dir.join("update.json"))?)?.0;
    ensure!(manifest.newer(CURRENT)?, "Already installed");
    Ok(manifest)
}

fn clean(dir: &Path) {
    for name in [
        "ZP-control-Setup.exe",
        "update.json",
        "ZP-control-Setup.part",
        "update.part",
    ] {
        let _ = fs::remove_file(dir.join(name));
    }
}

fn can_apply(core: &Core) -> bool {
    !core.closing.load(Ordering::Acquire)
        && enabled(core)
        && core.capture.lock().is_none()
        && core.workers.lock().is_empty()
}

// Only the first model reply of a fresh process can open this gate. Tray restores,
// page refreshes and settings saves always use the running copy.
#[derive(Default)]
pub struct Startup {
    checked: bool,
    waiting: Option<Value>,
    canceled: Arc<AtomicBool>,
}

impl Startup {
    pub fn begin(&mut self, core: &Arc<Core>, exe: &Path, reply: &Value) -> bool {
        if self.checked {
            return self.waiting.is_some();
        }
        self.checked = true;
        if !registered(exe) {
            (core.event)(
                "updateStatus",
                json!("Run ZP control from its installation folder to receive updates."),
            );
            return false;
        }
        let dir = core.home.join("updates");
        if !enabled(core) {
            clean(&dir);
            return false;
        }
        self.waiting = Some(reply.clone());
        let core = core.clone();
        let canceled = self.canceled.clone();
        (core.event)("startupProgress", json!({"phase":"check"}));
        thread::spawn(move || {
            if pending(&dir).is_err() {
                clean(&dir);
            }
            let result = check(&core, &dir, &canceled);
            if canceled.load(Ordering::Acquire) {
                return;
            }
            let message = match result {
                Ok(true) => {
                    (core.event)("startupProgress", json!({"phase":"install"}));
                    json!({"install":true})
                }
                Ok(false) => json!({"status":"You have the latest version."}),
                Err(_) => {
                    json!({"status":"Couldn’t verify an update. ZP control will try again on the next launch."})
                }
            };
            (core.event)("startupFinished", message);
        });
        true
    }

    // Only the native check can request installation. Skip always opens the current
    // version immediately, even when the network worker is blocked on a slow server.
    pub fn finish(&mut self, core: &Core, exe: &Path, result: &Value) -> bool {
        let Some(reply) = self.waiting.take() else {
            return false;
        };
        self.canceled.store(true, Ordering::Release);
        let status = if result["install"] == true {
            if install(core, exe).is_ok() {
                return true;
            }
            "Couldn’t start the update. ZP control will try again on the next launch."
        } else {
            result["status"]
                .as_str()
                .unwrap_or("Update skipped. ZP control will check on the next launch.")
        };
        (core.event)("updateStatus", json!(status));
        (core.event)("reply", reply);
        false
    }
}

fn install(core: &Core, exe: &Path) -> Result<()> {
    ensure!(
        registered(exe) && can_apply(core),
        "Installation is busy or unavailable"
    );
    let dir = core.home.join("updates");
    let manifest = pending(&dir)?;
    let path = dir.join("ZP-control-Setup.exe");
    let _verified = manifest.verified_file(&path)?;
    ensure!(can_apply(core), "Startup canceled");
    Command::new(&path)
        .current_dir(exe)
        .args([
            "/SP-",
            "/VERYSILENT",
            "/SUPPRESSMSGBOXES",
            "/NORESTART",
            "/NOCLOSEAPPLICATIONS",
            "/NORESTARTAPPLICATIONS",
            "/ZPCUPDATE=1",
            "/ZPCRESTART=1",
        ])
        .spawn()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::signature::{Ed25519KeyPair, KeyPair};

    const BYTES: &[u8] = b"example test data";

    fn sample() -> Manifest {
        Manifest {
            version: "1.20.3".into(),
            size: BYTES.len() as u64,
            sha256: hex(&Sha256::digest(BYTES)),
            signature: String::new(),
        }
    }

    #[test]
    fn only_a_newer_stable_version_is_eligible() -> Result<()> {
        let m = sample();
        assert!(m.newer("1.9.9")?);
        assert!(m.newer("1.20.2")?);
        assert!(!m.newer("1.20.3")?);
        assert!(!m.newer("1.20.4")?);
        assert!(!m.newer("2.0.0")?);
        assert_eq!(
            m.url(),
            format!("{RELEASES}/download/v1.20.3/ZP-control-Setup.exe")
        );
        for bad in [
            "1",
            "1.2",
            "1.2.3.4",
            "1.02.3",
            "1.2.65536",
            "1.2.3-rc1",
            "+1.2.3",
            "../1.2.3",
        ] {
            assert!(version(bad).is_err());
        }
        Ok(())
    }

    #[test]
    fn signature_binds_the_product_version_size_and_hash() -> Result<()> {
        let rng = ring::rand::SystemRandom::new();
        let private = Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
        let pair = Ed25519KeyPair::from_pkcs8(private.as_ref()).unwrap();
        let key = pair.public_key().as_ref();
        let m = sample();
        let signature = STANDARD.encode(pair.sign(m.message().as_bytes()).as_ref());
        let signed =
            json!({"size":m.size, "sha256":m.sha256, "version":m.version, "signature":signature});
        let bytes = serde_json::to_vec(&signed)?;
        assert_eq!(Manifest::from_signed(&bytes, key)?.sha256, m.sha256);
        assert!(read_manifest(&bytes[..]).is_err()); // This key is not the release key.
        for (field, value) in [
            ("size", json!(1)),
            ("size", json!(MAX_INSTALLER + 1)),
            ("version", json!("1.20.4")),
            ("sha256", json!("0".repeat(64))),
            ("signature", json!(STANDARD.encode([0; 64]))),
            ("url", json!("https://example.org")),
        ] {
            let mut changed = signed.clone();
            changed[field] = value;
            assert!(Manifest::from_signed(&serde_json::to_vec(&changed)?, key).is_err());
        }
        let mut extra = bytes;
        extra.resize(MAX_JSON as usize + 1, b' ');
        assert!(Manifest::from_signed(&extra, key).is_err());
        assert_eq!(STANDARD.decode(PUBLIC_KEY)?.len(), 32);
        Ok(())
    }

    #[test]
    fn preserves_previous_installer_on_bad_download_and_rechecks_at_launch() -> Result<()> {
        let root = tempfile::tempdir()?;
        let path = root.path().join("ZP-control-Setup.exe");
        let m = sample();
        fs::write(&path, b"old")?;
        for bytes in [
            &BYTES[1..],
            &[0u8; BYTES.len()][..],
            &[0u8; BYTES.len() + 1][..],
        ] {
            assert!(download(&m, bytes, &path, |_| true).is_err());
            assert_eq!(fs::read(&path)?, b"old");
            assert!(!path.with_extension("part").exists());
        }
        assert!(download(&m, BYTES, &path, |_| false).is_err());
        download(&m, BYTES, &path, |_| true)?;
        assert_eq!(fs::read(&path)?, BYTES);
        let held = m.verified_file(&path)?;
        assert!(OpenOptions::new().write(true).open(&path).is_err());
        drop(held);
        fs::write(&path, [0; BYTES.len()])?;
        assert!(m.verified_file(&path).is_err());
        Ok(())
    }

    #[test]
    fn accepts_only_expected_release_hosts_over_https() {
        for url in [
            "https://github.com/heavy333/ZP-control/releases/latest/download/update.json",
            "https://release-assets.githubusercontent.com/asset",
            "https://objects.githubusercontent.com/asset",
        ] {
            assert!(trusted(&Url::parse(url).unwrap()));
        }
        for url in [
            "http://github.com/file",
            "https://github.com.example.com/file",
            "https://example.org@github.com/file",
            "https://github.com:4443/file",
            "https://example.org/file",
        ] {
            assert!(!trusted(&Url::parse(url).unwrap()));
        }
    }

    #[test]
    fn installation_requires_an_idle_startup_and_enabled_preference() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let core = Core::new(
            dir.path().join("data"),
            dir.path().join("videos"),
            crate::media::Tools::from_dir(Path::new("")),
            Arc::new(|_, _| {}),
        )?;
        assert!(can_apply(&core));
        core.closing.store(true, Ordering::Release);
        assert!(!can_apply(&core));
        core.closing.store(false, Ordering::Release);
        core.workers.lock().insert(
            "test".into(),
            Arc::new(std::sync::atomic::AtomicBool::new(false)),
        );
        assert!(!can_apply(&core));
        core.workers.lock().clear();
        core.data.lock().settings["autoUpdate"] = json!(false);
        assert!(!can_apply(&core));
        Ok(())
    }

    #[test]
    fn skipping_launch_releases_the_library_only_once_and_ignores_late_results() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let sent = Arc::new(parking_lot::Mutex::new(Vec::new()));
        let log = sent.clone();
        let core = Core::new(
            dir.path().join("data"),
            dir.path().join("videos"),
            crate::media::Tools::from_dir(Path::new("")),
            Arc::new(move |topic, value| log.lock().push((topic.to_string(), value))),
        )?;
        let reply = json!({"id":1, "data":{"library":[]}});
        let mut startup = Startup {
            checked: true,
            waiting: Some(reply.clone()),
            ..Default::default()
        };
        assert!(startup.begin(&core, dir.path(), &reply));
        assert!(!startup.finish(&core, dir.path(), &Value::Null));
        assert!(startup.canceled.load(Ordering::Acquire));
        assert!(!startup.finish(&core, dir.path(), &json!({"install":true})));
        assert!(!startup.begin(&core, dir.path(), &reply));
        let sent = sent.lock();
        assert_eq!(sent.iter().filter(|(k, _)| k == "reply").count(), 1);
        assert_eq!(sent.last().unwrap().1, reply);
        Ok(())
    }

    #[test]
    fn a_cancelled_or_disabled_check_never_opens_a_connection() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let core = Core::new(
            dir.path().join("data"),
            dir.path().join("videos"),
            crate::media::Tools::from_dir(Path::new("")),
            Arc::new(|_, _| {}),
        )?;
        assert_eq!(
            check(&core, dir.path(), &AtomicBool::new(true))
                .unwrap_err()
                .to_string(),
            "Update canceled"
        );
        core.data.lock().settings["autoUpdate"] = json!(false);
        assert_eq!(
            check(&core, dir.path(), &AtomicBool::new(false))
                .unwrap_err()
                .to_string(),
            "Update canceled"
        );
        Ok(())
    }
}
