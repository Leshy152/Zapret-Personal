use reqwest::redirect::Policy;
use serde::Serialize;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Serialize)]
pub struct ServiceCheck {
    pub status: String, // "online" | "offline"
    pub latency_ms: Option<u64>,
    pub http_code: Option<u16>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ServicesProbeResult {
    pub discord: ServiceCheck,
    pub youtube: ServiceCheck,
}

#[derive(Debug, Clone)]
pub struct StrategyProbeResult {
    pub discord: ServiceCheck,
    pub youtube: ServiceCheck,
    pub ytimg_ok: bool,
}

impl StrategyProbeResult {
    /// Чем выше tier, тем лучше стратегия:
    /// 3 = Discord + YouTube + YouTube Media (ytimg)
    /// 2 = Discord + YouTube
    /// 1 = только один из двух (Discord или YouTube)
    /// 0 = оба недоступны
    pub fn tier(&self) -> u8 {
        let d = self.discord.status == "online";
        let y = self.youtube.status == "online";
        match (d, y, self.ytimg_ok) {
            (true, true, true) => 3,
            (true, true, false) => 2,
            (true, false, _) | (false, true, _) => 1,
            _ => 0,
        }
    }

    pub fn avg_latency_ms(&self) -> Option<u64> {
        let mut sum = 0u64;
        let mut count = 0u64;
        if let Some(ms) = self.discord.latency_ms {
            if self.discord.status == "online" {
                sum += ms;
                count += 1;
            }
        }
        if let Some(ms) = self.youtube.latency_ms {
            if self.youtube.status == "online" {
                sum += ms;
                count += 1;
            }
        }
        if count > 0 {
            Some((sum / count).max(1))
        } else {
            None
        }
    }
}

fn build_client(timeout_secs: u64, connect_secs: u64) -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(timeout_secs))
        .connect_timeout(Duration::from_secs(connect_secs))
        .redirect(Policy::none())
        .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) ZapretUI/0.1")
        .build()
        .map_err(|e| format!("Ошибка HTTP-клиента: {e}"))
}

pub async fn check_services() -> ServicesProbeResult {
    let client = match build_client(4, 3) {
        Ok(c) => c,
        Err(err_msg) => {
            let failed = ServiceCheck {
                status: "offline".to_string(),
                latency_ms: None,
                http_code: None,
                error: Some(err_msg),
            };
            return ServicesProbeResult {
                discord: failed.clone(),
                youtube: failed,
            };
        }
    };

    let (discord, youtube) = tokio::join!(
        probe_endpoint(&client, "https://discord.com/api/v10/gateway"),
        probe_endpoint(&client, "https://www.youtube.com/generate_204"),
    );

    ServicesProbeResult { discord, youtube }
}

pub async fn probe_for_autotest() -> StrategyProbeResult {
    let client = match build_client(3, 2) {
        Ok(c) => c,
        Err(err_msg) => {
            let failed = ServiceCheck {
                status: "offline".to_string(),
                latency_ms: None,
                http_code: None,
                error: Some(err_msg),
            };
            return StrategyProbeResult {
                discord: failed.clone(),
                youtube: failed,
                ytimg_ok: false,
            };
        }
    };

    let (discord, youtube, ytimg) = tokio::join!(
        probe_endpoint(&client, "https://discord.com/api/v10/gateway"),
        probe_endpoint(&client, "https://www.youtube.com/generate_204"),
        probe_endpoint(&client, "https://i.ytimg.com/generate_204"),
    );

    StrategyProbeResult {
        discord,
        youtube,
        ytimg_ok: ytimg.status == "online",
    }
}

async fn probe_endpoint(client: &reqwest::Client, url: &str) -> ServiceCheck {
    let started = Instant::now();
    match client.get(url).send().await {
        Ok(resp) => {
            let elapsed = started.elapsed().as_millis() as u64;
            let code = resp.status().as_u16();
            if code < 500 {
                ServiceCheck {
                    status: "online".to_string(),
                    latency_ms: Some(elapsed.max(1)),
                    http_code: Some(code),
                    error: None,
                }
            } else {
                ServiceCheck {
                    status: "offline".to_string(),
                    latency_ms: Some(elapsed.max(1)),
                    http_code: Some(code),
                    error: Some(format!("HTTP {code}")),
                }
            }
        }
        Err(err) => {
            let msg = if err.is_timeout() {
                "Таймаут соединения".to_string()
            } else if err.is_connect() {
                "Нет соединения".to_string()
            } else {
                "Недоступен".to_string()
            };
            ServiceCheck {
                status: "offline".to_string(),
                latency_ms: None,
                http_code: None,
                error: Some(msg),
            }
        }
    }
}
