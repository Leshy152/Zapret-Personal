use crate::config::{save_config, AppConfig};
use crate::probe::probe_for_autotest;
use crate::process::{start_process, ProcessManager, ProcessStatus};
use crate::strategy::{parse_strategy_bat, StrategyItem};
use crate::AppHandle;
use serde::Serialize;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Debug, Clone, Serialize)]
pub struct CandidateScore {
    pub file_name: String,
    pub display_name: String,
    pub tier: u8,
    pub avg_latency_ms: u64,
    pub discord_ok: bool,
    pub youtube_ok: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct AutotestProgress {
    pub current_index: usize,
    pub total: usize,
    pub current_file: String,
    pub current_name: String,
    pub passed_count: usize,
    pub best_name: Option<String>,
    pub best_latency_ms: Option<u64>,
    pub best_tier: u8,
}

#[derive(Debug, Clone, Serialize)]
pub struct AutotestFinished {
    pub cancelled: bool,
    pub applied: bool,
    pub tested_count: usize,
    pub passed_count: usize,
    pub total: usize,
    pub best_file: Option<String>,
    pub best_name: Option<String>,
    pub best_latency_ms: Option<u64>,
    pub best_tier: u8,
    pub process: ProcessStatus,
    pub message: String,
}

pub struct AutotestController {
    pub running: Arc<AtomicBool>,
    pub cancel: Arc<AtomicBool>,
}

impl Default for AutotestController {
    fn default() -> Self {
        Self {
            running: Arc::new(AtomicBool::new(false)),
            cancel: Arc::new(AtomicBool::new(false)),
        }
    }
}

pub fn is_better_candidate(new: &CandidateScore, current: Option<&CandidateScore>) -> bool {
    if new.tier == 0 {
        return false;
    }
    match current {
        None => true,
        Some(prev) => {
            if new.tier != prev.tier {
                new.tier > prev.tier
            } else {
                new.avg_latency_ms < prev.avg_latency_ms
            }
        }
    }
}

pub fn spawn_autotest(
    app: AppHandle,
    zapret_dir: PathBuf,
    strategies: Vec<StrategyItem>,
    config_path: PathBuf,
    config: Arc<Mutex<AppConfig>>,
    process: Arc<Mutex<ProcessManager>>,
    running_flag: Arc<AtomicBool>,
    cancel_flag: Arc<AtomicBool>,
) {
    tokio::spawn(async move {
        let total = strategies.len();
        let mut best: Option<CandidateScore> = None;
        let mut passed_count = 0usize;
        let mut tested_count = 0usize;
        let mut cancelled = false;
        let mut conflict = None;

        for (idx, item) in strategies.iter().enumerate() {
            if cancel_flag.load(Ordering::Relaxed) {
                cancelled = true;
                break;
            }

            tested_count = idx + 1;
            let progress = AutotestProgress {
                current_index: tested_count,
                total,
                current_file: item.file_name.clone(),
                current_name: item.display_name.clone(),
                passed_count,
                best_name: best.as_ref().map(|b| b.display_name.clone()),
                best_latency_ms: best.as_ref().map(|b| b.avg_latency_ms),
                best_tier: best.as_ref().map(|b| b.tier).unwrap_or(0),
            };
            let _ = app.emit("autotest-progress", progress);

            let parsed = match parse_strategy_bat(&zapret_dir, &item.file_name) {
                Ok(p) => p,
                Err(_) => continue,
            };

            let proc_arc = Arc::clone(&process);
            let app_clone = app.clone();
            let file_clone = item.file_name.clone();
            let start_res = tokio::task::spawn_blocking(move || {
                start_process(&proc_arc, &app_clone, file_clone, parsed)
            })
            .await;

            if let Ok(st) = &start_res {
                if st
                    .error
                    .as_deref()
                    .is_some_and(|e| e.starts_with(crate::conflict::BUSY))
                {
                    conflict = Some(st.clone());
                    break;
                }
            }
            let started_ok = match start_res {
                Ok(st) => st.state == "running",
                Err(_) => false,
            };

            if !started_ok {
                continue;
            }

            if cancel_flag.load(Ordering::Relaxed) {
                cancelled = true;
                break;
            }

            // Short warm-up for WinDivert filter activation before probing endpoints.
            tokio::time::sleep(Duration::from_millis(450)).await;

            if cancel_flag.load(Ordering::Relaxed) {
                cancelled = true;
                break;
            }

            let probe = probe_for_autotest().await;
            let tier = probe.tier();

            if tier > 0 {
                if tier >= 2 {
                    passed_count += 1;
                }
                let candidate = CandidateScore {
                    file_name: item.file_name.clone(),
                    display_name: item.display_name.clone(),
                    tier,
                    avg_latency_ms: probe.avg_latency_ms().unwrap_or(9999),
                    discord_ok: probe.discord.status == "online",
                    youtube_ok: probe.youtube.status == "online",
                };
                if is_better_candidate(&candidate, best.as_ref()) {
                    best = Some(candidate);
                }
            }
        }

        // Apply best candidate if found and not cancelled; otherwise stop cleanly.
        let (applied, final_status, message) = if let Some(st) = conflict {
            (false, st.clone(), st.error.unwrap_or_default())
        } else if cancelled {
            let proc_arc = Arc::clone(&process);
            let st = tokio::task::spawn_blocking(move || proc_arc.lock().unwrap().stop())
                .await
                .unwrap_or_default();
            (false, st, "Автоподбор остановлен пользователем".to_string())
        } else if let Some(ref winner) = best {
            {
                let mut cfg = config.lock().unwrap();
                cfg.last_strategy = Some(winner.file_name.clone());
                let _ = save_config(&config_path, &cfg);
            }

            let parsed_winner = parse_strategy_bat(&zapret_dir, &winner.file_name);
            match parsed_winner {
                Ok(parsed) => {
                    let proc_arc = Arc::clone(&process);
                    let app_clone = app.clone();
                    let winner_file = winner.file_name.clone();
                    let st = tokio::task::spawn_blocking(move || {
                        start_process(&proc_arc, &app_clone, winner_file, parsed)
                    })
                    .await
                    .unwrap_or_default();

                    let msg = if winner.tier >= 2 {
                        format!(
                            "Лучшая: {} ({} мс)",
                            winner.display_name, winner.avg_latency_ms
                        )
                    } else {
                        format!(
                            "Частично: {} ({} мс)",
                            winner.display_name, winner.avg_latency_ms
                        )
                    };
                    (st.state == "running", st, msg)
                }
                Err(e) => {
                    let proc_arc = Arc::clone(&process);
                    let st = tokio::task::spawn_blocking(move || proc_arc.lock().unwrap().stop())
                        .await
                        .unwrap_or_default();
                    (false, st, e)
                }
            }
        } else {
            let proc_arc = Arc::clone(&process);
            let st = tokio::task::spawn_blocking(move || proc_arc.lock().unwrap().stop())
                .await
                .unwrap_or_default();
            (
                false,
                st,
                "Не удалось найти рабочую стратегию. Проверьте сеть или DNS.".to_string(),
            )
        };

        running_flag.store(false, Ordering::SeqCst);
        cancel_flag.store(false, Ordering::SeqCst);

        let finished = AutotestFinished {
            cancelled,
            applied,
            tested_count,
            passed_count,
            total,
            best_file: best.as_ref().map(|b| b.file_name.clone()),
            best_name: best.as_ref().map(|b| b.display_name.clone()),
            best_latency_ms: best.as_ref().map(|b| b.avg_latency_ms),
            best_tier: best.as_ref().map(|b| b.tier).unwrap_or(0),
            process: final_status,
            message,
        };
        let _ = app.emit("autotest-finished", finished);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cand(name: &str, tier: u8, ms: u64) -> CandidateScore {
        CandidateScore {
            file_name: format!("general ({name}).bat"),
            display_name: name.to_string(),
            tier,
            avg_latency_ms: ms,
            discord_ok: tier >= 2,
            youtube_ok: tier >= 2,
        }
    }

    #[test]
    fn picks_higher_tier_then_lower_latency() {
        let zero = cand("FAIL", 0, 10);
        assert!(!is_better_candidate(&zero, None));

        let partial = cand("PARTIAL", 1, 50);
        assert!(is_better_candidate(&partial, None));

        let both_slow = cand("ALT", 2, 220);
        assert!(is_better_candidate(&both_slow, Some(&partial)));

        let both_fast = cand("ALT4", 2, 110);
        assert!(is_better_candidate(&both_fast, Some(&both_slow)));
        assert!(!is_better_candidate(&both_slow, Some(&both_fast)));

        let full_with_media = cand("FAKE TLS", 3, 180);
        assert!(is_better_candidate(&full_with_media, Some(&both_fast)));
    }
}
