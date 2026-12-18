use base64::{engine::general_purpose::STANDARD, Engine};
use std::path::Path;
use windows_sys::Win32::NetworkManagement::IpHelper::{FreeMibTable, GetIfTable2};
pub fn adapters() -> Result<Vec<u32>, String> {
    let mut table = std::ptr::null_mut();
    let err = unsafe { GetIfTable2(&mut table) };
    if err != 0 {
        return Err(format!("Ошибка чтения интерфейсов Windows ({err})"));
    }
    let mut ids = vec![];
    unsafe {
        let rows = std::slice::from_raw_parts(
            std::ptr::addr_of!((*table).Table)
                .cast::<windows_sys::Win32::NetworkManagement::IpHelper::MIB_IF_ROW2>(),
            (*table).NumEntries as usize,
        );
        let name = |s: &[u16]| {
            String::from_utf16_lossy(&s[..s.iter().position(|x| *x == 0).unwrap_or(s.len())])
                .to_lowercase()
        };
        for r in rows {
            if r.OperStatus == 1
                && (name(&r.Alias) == "happ-xray"
                    || name(&r.Description).starts_with("happ tunnel"))
            {
                ids.push(r.InterfaceIndex);
            }
        }
        FreeMibTable(table.cast());
    }
    ids.sort_unstable();
    Ok(ids)
}
pub const DISCORD:&str="discord.com,discord.gg,discord.media,discordapp.com,discordapp.net,discordcdn.com,discord.app,discord.co,discord.gift,discord.gifts,discord.dev,discordstatus.com,discord-activities.com,discordactivities.com,discordsays.com,discordsez.com,discord-attachments-uploads-prd.storage.googleapis.com,dis.gd";
pub const YOUTUBE:&str="youtube.com,youtu.be,youtube-nocookie.com,googlevideo.com,ytimg.com,yt3.ggpht.com,yt4.ggpht.com,yt3.googleusercontent.com,youtubei.googleapis.com,youtube.googleapis.com,youtubeembeddedplayer.googleapis.com,youtubekids.com,youtube-ui.l.google.com,wide-youtube.l.google.com,yt-video-upload.l.google.com,ytimg.l.google.com,jnn-pa.googleapis.com";
pub fn url() -> String {
    let sites: Vec<_> = DISCORD
        .split(',')
        .chain(YOUTUBE.split(','))
        .map(|d| format!("domain:{d}"))
        .collect();
    let profile = serde_json::json!({"Name":"Zapret Personal - Discord + YouTube","GlobalProxy":true,"RouteOrder":"block-direct-proxy","DirectSites":sites,"DirectIp":["10.0.0.0/8","172.16.0.0/12","192.168.0.0/16","169.254.0.0/16","127.0.0.0/8","::1/128","fc00::/7","fe80::/10"],"BlockSites":[],"BlockIp":[],"ProxySites":[],"ProxyIp":[],"DomainStrategy":"AsIs","FakeDNS":false});
    format!(
        "happ://routing/onadd/{}",
        STANDARD.encode(profile.to_string())
    )
}
pub fn apply(args: &[String], ids: &[u32]) -> Result<Vec<String>, String> {
    if !args.iter().any(|s| s == "--name=Discord Voice")
        || !args.iter().any(|s| s == "--name=Domain TLS")
        || args.iter().any(|s| s.starts_with("--wf-raw"))
    {
        return Err(
            "Для этого набора выберите встроенные стратегии либо отключите режим Happ.".into(),
        );
    }
    let mut out = vec![];
    if !ids.is_empty() {
        out.push(format!(
            "--wf-raw-filter={}",
            ids.iter()
                .map(|i| format!("ifIdx != {i}"))
                .collect::<Vec<_>>()
                .join(" and ")
        ))
    }
    for group in args.split(|s| s == "--new") {
        if group.is_empty()
            || group
                .iter()
                .any(|s| s.starts_with("--ipset=") || s.starts_with("--name=GameFilter"))
        {
            continue;
        }
        if out.iter().any(|s: &String| s.starts_with("--wf-tcp-out=")) {
            out.push("--new".into());
        }
        for a in group {
            if let Some(path) = a.strip_prefix("--hostlist=") {
                match Path::new(path).file_name().and_then(|p| p.to_str()) {
                    Some("list-google.txt") => out.push(format!("--hostlist-domains={YOUTUBE}")),
                    Some("list-general.txt") => {
                        out.push(format!("--hostlist-domains={DISCORD},{YOUTUBE}"))
                    }
                    _ => {}
                }
            } else if a.starts_with("--wf-tcp-out=") {
                out.push("--wf-tcp-out=80,443,2053,2083,2087,2096,8443".into())
            } else if a.starts_with("--wf-udp-out=") {
                out.push("--wf-udp-out=443,19294-19344,50000-50100".into())
            } else {
                out.push(a.clone())
            }
        }
    }
    Ok(out)
}
#[test]
fn all_profiles() {
    let d =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("resources/zapret/zapret-discord-youtube-2.0.0");
    let items = crate::strategy::scan_strategies(&d).unwrap();
    assert_eq!(items.len(), 24);
    for i in items {
        let a = crate::strategy::parse_strategy_bat(&d, &i.file_name)
            .unwrap()
            .args;
        let b = apply(&a, &[25]).unwrap();
        let s = b.join(" ");
        assert!(
            s.contains("ifIdx != 25")
                && s.contains("Discord Voice")
                && s.contains("googlevideo.com")
                && s.contains("discord.com")
                && !s.contains("--ipset=")
                && !s.contains("--hostlist=")
                && !s.contains("--new --new"),
            "{}",
            i.file_name
        );
        assert!(!apply(&a, &[]).unwrap().join(" ").contains("ifIdx"));
    }
}
#[test]
fn profile() {
    let v: serde_json::Value = serde_json::from_slice(
        &STANDARD
            .decode(url().strip_prefix("happ://routing/onadd/").unwrap())
            .unwrap(),
    )
    .unwrap();
    assert_eq!(v["GlobalProxy"], true);
    assert!(v["DirectSites"]
        .as_array()
        .unwrap()
        .iter()
        .any(|v| v == "domain:youtube.com"));
    assert!(!v.to_string().contains("domain:google.com"));
}

#[test]
#[ignore = "requires original winws2 binaries; validates arguments without activating WinDivert"]
fn check_engine() {
    let d =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("resources/zapret/zapret-discord-youtube-2.0.0");
    assert!(crate::integrity::verify_bundled_manifest(&d).is_ok());
    for i in crate::strategy::scan_strategies(&d).unwrap() {
        let p = crate::strategy::parse_strategy_bat(&d, &i.file_name).unwrap();
        let a = apply(&p.args, &[25]).unwrap();
        let r = std::process::Command::new(&p.executable)
            .current_dir(&p.working_dir)
            .arg("--dry-run")
            .args(a)
            .output()
            .unwrap();
        assert!(
            r.status.success(),
            "{} {} {} {}",
            i.file_name,
            r.status,
            String::from_utf8_lossy(&r.stdout),
            String::from_utf8_lossy(&r.stderr)
        );
    }
}
#[test]
fn export_profile_if_requested() {
    if let Ok(dir) = std::env::var("ZP_EXPORT_DIR") {
        std::fs::write(Path::new(&dir).join("Happ-Discord-YouTube.txt"), url()).unwrap();
    }
}
