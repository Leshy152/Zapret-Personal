use crate::{tg, tools, AppHandle, AppState};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{fs, path::Path, sync::Arc, time::Duration};
type R<T> = Result<T, String>;
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const EXE: &str = "Zapret-Personal.exe";
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum Part {
    Shell,
    Engine,
    Proxy,
}
impl Part {
    pub fn name(self) -> &'static str {
        match self {
            Self::Shell => "Zapret Personal",
            Self::Engine => "Zapret Discord YouTube",
            Self::Proxy => "TgWsProxy",
        }
    }
    pub fn repo(self) -> &'static str {
        match self {
            Self::Shell => "Leshy152/Zapret-Personal",
            Self::Engine => "Flowseal/zapret-discord-youtube",
            Self::Proxy => "Flowseal/tg-ws-proxy",
        }
    }
    fn filename(self, v: &str) -> String {
        match self {
            Self::Shell => EXE.into(),
            Self::Engine => format!("zapret-discord-youtube-{v}.zip"),
            Self::Proxy => tg::NAME.into(),
        }
    }
}
#[derive(Deserialize)]
struct Release {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    assets: Vec<Asset>,
}
#[derive(Deserialize)]
struct Asset {
    name: String,
    digest: Option<String>,
    size: u64,
    browser_download_url: String,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Offer {
    pub part: Part,
    pub current: String,
    pub version: String,
    pub digest: String,
    pub size: u64,
    tag: String,
}
pub fn hash(data: &[u8]) -> String {
    format!("{:x}", Sha256::digest(data))
}
fn ver(v: &str) -> R<[u32; 3]> {
    let n = v.split('.').collect::<Vec<_>>();
    if n.len() != 3
        || n.iter()
            .any(|s| s.is_empty() || s.len() > 8 || !s.bytes().all(|c| c.is_ascii_digit()))
    {
        return Err("Неизвестный формат версии".into());
    }
    Ok([
        n[0].parse().unwrap(),
        n[1].parse().unwrap(),
        n[2].parse().unwrap(),
    ])
}
fn client() -> R<reqwest::Client> {
    reqwest::Client::builder()
        .https_only(true)
        .timeout(Duration::from_secs(90))
        .user_agent(concat!("Zapret-Personal/", env!("CARGO_PKG_VERSION")))
        .redirect(reqwest::redirect::Policy::custom(|a| {
            if a.previous().len() < 5
                && a.url().scheme() == "https"
                && matches!(
                    a.url().host_str(),
                    Some(
                        "github.com"
                            | "release-assets.githubusercontent.com"
                            | "objects.githubusercontent.com"
                            | "api.github.com"
                    )
                )
            {
                a.follow()
            } else {
                a.stop()
            }
        }))
        .build()
        .map_err(|e| e.to_string())
}
async fn get(url: &str, limit: u64) -> R<Vec<u8>> {
    let mut r = client()?
        .get(url)
        .send()
        .await
        .map_err(|_| "Нет связи с GitHub")?;
    if !r.status().is_success() {
        return Err(format!("GitHub HTTP {}", r.status().as_u16()));
    }
    let mut b = vec![];
    while let Some(chunk) = r.chunk().await.map_err(|_| "Загрузка прервана")? {
        if b.len() as u64 + chunk.len() as u64 > limit {
            return Err("Превышен размер файла".into());
        }
        b.extend_from_slice(&chunk)
    }
    Ok(b)
}
fn url(p: Part, tag: &str, v: &str) -> String {
    format!(
        "https://github.com/{}/releases/download/{}/{}",
        p.repo(),
        tag,
        p.filename(v)
    )
}
fn parse(p: Part, current: &str, r: Release, repair: bool) -> R<Option<Offer>> {
    if r.draft || r.prerelease {
        return Ok(None);
    }
    let tag = r.tag_name;
    let v = tag.strip_prefix('v').unwrap_or(&tag);
    let latest = ver(v)?;
    let local = ver(current.trim_start_matches('v'))?;
    if latest < local || (latest == local && !repair) {
        return Ok(None);
    }
    let a = r
        .assets
        .iter()
        .find(|a| a.name == p.filename(v))
        .ok_or("Нет пакета Windows x64")?;
    if a.size > 96 * 1024 * 1024 || a.browser_download_url != url(p, &tag, v) {
        return Err("Неверный адрес или размер пакета".into());
    }
    let digest = a
        .digest
        .as_deref()
        .and_then(|d| d.strip_prefix("sha256:"))
        .filter(|s| s.len() == 64 && s.bytes().all(|c| c.is_ascii_hexdigit()))
        .ok_or("GitHub не вернул SHA-256")?;
    if p == Part::Shell
        && !r.assets.iter().any(|s| {
            s.name == format!("{EXE}.sig")
                && s.browser_download_url == format!("{}.sig", a.browser_download_url)
        })
    {
        return Err("Отсутствует подпись релиза".into());
    }
    Ok(Some(Offer {
        part: p,
        current: current.into(),
        version: v.into(),
        digest: digest.into(),
        size: a.size,
        tag,
    }))
}
async fn latest(p: Part, s: &AppState, include_new: bool) -> R<Option<Offer>> {
    let mut repair = false;
    let current = match p {
        Part::Shell => VERSION.into(),
        Part::Engine => {
            let Some(dir) = crate::current_effective_dir(s) else {
                return Ok(None);
            };
            tools::read_local_zapret_version(&dir)
        }
        Part::Proxy => match tg::installed() {
            Some((v, _)) => {
                repair = !tg::intact();
                v
            }
            None if include_new => "0.0.0".into(),
            None => return Ok(None),
        },
    };
    parse(p, &current, metadata(p).await?, repair)
}
async fn metadata(p: Part) -> R<Release> {
    let api = format!("https://api.github.com/repos/{}/releases/latest", p.repo());
    match get(&api, 2_000_000).await {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|_| "Неверный ответ GitHub".into()),
        Err(e) if e == "GitHub HTTP 403" || e == "GitHub HTTP 429" => web_metadata(p).await,
        Err(e) => Err(e),
    }
}
async fn web_metadata(p: Part) -> R<Release> {
    let root = format!("https://github.com/{}/releases", p.repo());
    let response = client()?
        .head(format!("{root}/latest"))
        .send()
        .await
        .map_err(|_| "Нет связи с GitHub")?;
    let tag = response
        .url()
        .as_str()
        .strip_prefix(&format!("{root}/tag/"))
        .ok_or("Нет тега GitHub")?
        .to_owned();
    let v = tag.strip_prefix('v').unwrap_or(&tag);
    ver(v)?;
    let bytes = get(&format!("{root}/expanded_assets/{tag}"), 2_000_000).await?;
    let html = std::str::from_utf8(&bytes).map_err(|_| "Ошибка страницы GitHub")?;
    let link = url(p, &tag, v);
    let mut assets = vec![];
    for suffix in ["", ".sig"] {
        let address = format!("{link}{suffix}");
        let marker = format!("href=\"{}\"", &address["https://github.com".len()..]);
        let Some((_, tail)) = html.split_once(&marker) else {
            continue;
        };
        let block = tail.split("</li>").next().unwrap_or("");
        let digest = block
            .split_once(">sha256:")
            .and_then(|(_, t)| t.split('<').next())
            .map(|s| format!("sha256:{s}"));
        assets.push(Asset {
            name: format!("{}{suffix}", p.filename(v)),
            browser_download_url: address,
            digest,
            size: 0,
        });
    }
    Ok(Release {
        tag_name: tag,
        draft: false,
        prerelease: false,
        assets,
    })
}
pub fn check(
    a: AppHandle,
    s: Arc<AppState>,
    only_proxy: bool,
    manual: bool,
    wake: impl FnOnce() + Send + 'static,
) {
    tokio::spawn(async move {
        let mut errors = vec![];
        let mut offers = vec![];
        for p in [Part::Shell, Part::Engine, Part::Proxy] {
            if only_proxy && p != Part::Proxy {
                continue;
            }
            match latest(p, &s, only_proxy).await {
                Ok(Some(o)) => offers.push(o),
                Ok(None) => {}
                Err(e) => errors.push(format!("{}: {e}", p.name())),
            }
        }
        let show = !offers.is_empty();
        let _ = a.emit("offers", (offers, errors.join("\n"), manual));
        if show {
            wake();
        }
    });
}
fn validate(o: &Offer, b: &[u8], sig: Option<&str>) -> R<()> {
    if b.is_empty() || (o.size > 0 && b.len() as u64 != o.size) || hash(b) != o.digest {
        return Err("SHA-256 не совпадает. Установка отменена.".into());
    }
    if o.part == Part::Shell {
        let msg = format!("Zapret-Personal/v{}/{}", o.version, o.digest);
        crate::integrity::verify_ed25519_with_key(
            msg.as_bytes(),
            sig.ok_or("Нет подписи")?,
            include_str!("../release.pub"),
        )?;
    }
    Ok(())
}
fn replace(dest: &Path, data: &[u8]) -> R<()> {
    use std::io::Write;
    let dir = dest.parent().ok_or("Недоступная папка")?;
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let tmp = dir.join(format!(
        ".zp-{:016x}.tmp",
        rand_core::RngCore::next_u64(&mut rand_core::OsRng)
    ));
    let mut f = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)
        .map_err(|e| e.to_string())?;
    f.write_all(data)
        .and_then(|_| f.sync_all())
        .map_err(|e| e.to_string())?;
    drop(f);
    let backup = tmp.with_extension("previous");
    let existed = dest.exists();
    if existed {
        fs::rename(dest, &backup).map_err(|e| e.to_string())?
    }
    if let Err(e) = fs::rename(&tmp, dest) {
        if existed {
            let _ = fs::rename(&backup, dest);
        }
        return Err(e.to_string());
    }
    if existed {
        let _ = fs::rename(backup, dest.with_extension("previous"));
    }
    Ok(())
}
pub async fn install(o: Offer, a: AppHandle, s: Arc<AppState>) -> R<String> {
    // Metadata is fetched a second time so consent cannot transfer to a different asset.
    let mut recheck = latest(o.part, &s, true).await?;
    if let Some(r) = &mut recheck {
        if r.size == 0 || o.size == 0 {
            r.size = o.size;
        }
    }
    if recheck.as_ref() != Some(&o) {
        return Err("Релиз изменился. Повторите проверку.".into());
    }
    let link = url(o.part, &o.tag, &o.version);
    let sig = if o.part == Part::Shell {
        Some(
            String::from_utf8(get(&format!("{link}.sig"), 512).await?)
                .map_err(|_| "Ошибка подписи")?,
        )
    } else {
        None
    };
    let b = get(
        &link,
        if o.size == 0 {
            96 * 1024 * 1024
        } else {
            o.size
        },
    )
    .await?;
    validate(&o, &b, sig.as_deref())?;
    match o.part {
        Part::Shell => {
            let path = std::env::current_exe().map_err(|e| e.to_string())?;
            replace(&path, &b)?;
            return Ok(format!(
                "Установлена версия {}. Выйдите через трей и откройте программу снова.",
                o.version
            ));
        }
        Part::Proxy => {
            let path = tg::path();
            let start = tg::running() || o.current == "0.0.0" || s.config.lock().unwrap().tg;
            if tg::running() {
                tg::set(false).map_err(|e| e.to_string())?;
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
            replace(&path, &b)?;
            replace(
                &path.with_extension("verified"),
                &serde_json::to_vec(&(&o.version, &o.digest)).unwrap(),
            )?;
            if start {
                tg::set(true).map_err(|e| e.to_string())?;
                let mut c = s.config.lock().unwrap();
                c.tg = true;
                crate::save_config(&s.config_path, &c)?;
            }
        }
        Part::Engine => {
            let dir = crate::current_effective_dir(&s).ok_or("Нет папки Zapret")?;
            let store = crate::hash_store_path_from_config(&s.config_path);
            let running = {
                let mut p = s.process.lock().unwrap();
                let on = p.status().state == "running";
                if on {
                    p.stop();
                }
                on
            };
            let result = tools::extract_zapret_zip_verified(&b, &dir, &o.version, Some(&store));
            if running {
                crate::toggle_zapret(true, a, s).await?;
            }
            result?;
        }
    }
    Ok(format!("{} обновлён до {}", o.part.name(), o.version))
}
#[cfg(test)]
mod tests {
    use super::*;
    fn sample() -> Release {
        Release {
            tag_name: "v1.13.0".into(),
            draft: false,
            prerelease: false,
            assets: vec![Asset {
                name: tg::NAME.into(),
                digest: Some(format!("sha256:{}", hash(b"ok"))),
                size: 2,
                browser_download_url: url(Part::Proxy, "v1.13.0", "1.13.0"),
            }],
        }
    }
    #[test]
    fn reject_downgrades() {
        assert!(parse(Part::Proxy, "1.14.0", sample(), true)
            .unwrap()
            .is_none());
        assert!(ver("1.2.3/../").is_err())
    }
    #[test]
    fn block_redirect_or_missing_digest() {
        let mut r = sample();
        r.assets[0].browser_download_url.push('x');
        assert!(parse(Part::Proxy, "1.0.0", r, false).is_err());
        let mut r = sample();
        r.assets[0].digest = None;
        assert!(parse(Part::Proxy, "1.0.0", r, false).is_err())
    }
    #[test]
    fn reject_tampering() {
        let mut o = parse(Part::Proxy, "1.12.0", sample(), false)
            .unwrap()
            .unwrap();
        validate(&o, b"ok", None).unwrap();
        assert!(validate(&o, b"no", None).is_err());
        o.part = Part::Shell;
        assert!(validate(&o, b"ok", Some("fake")).is_err())
    }
}

#[cfg(test)]
#[tokio::test]
#[ignore = "live GitHub release metadata only"]
async fn live_metadata() {
    for p in [Part::Engine, Part::Proxy] {
        let o = parse(p, "0.0.0", web_metadata(p).await.unwrap(), false)
            .unwrap()
            .unwrap();
        println!("{} {} {}", p.repo(), o.version, o.digest);
    }
}

#[cfg(test)]
#[test]
#[ignore = "requires signed release files in ZP_ARTIFACT"]
fn release_signature() {
    let p = std::env::var("ZP_ARTIFACT").unwrap();
    let b = fs::read(&p).unwrap();
    let sig = fs::read_to_string(format!("{p}.sig")).unwrap();
    let mut o = Offer {
        part: Part::Shell,
        current: "0.0.0".into(),
        version: VERSION.into(),
        tag: format!("v{VERSION}"),
        digest: hash(&b),
        size: b.len() as u64,
    };
    validate(&o, &b, Some(&sig)).unwrap();
    o.version = "99.99.99".into();
    assert!(validate(&o, &b, Some(&sig)).is_err());
}
