//! `cast-fleet-sim` — deterministic telemetry flood simulator for the QA
//! harness (gate 1: 4-Match Telemetry Flood).
//!
//! Replays Rocket League SOS and CS2 GSI fixtures through the real adapters in
//! concurrent tasks for a fixed duration, measures per-update processing
//! latency and resident memory, and prints one JSON line:
//!
//! ```json
//! {"matches":4,"seconds":15.0,"updates":900000,"p50_ms":0.02,"p99_ms":0.08,
//!  "max_ms":1.2,"rss_kb":24000,"pass_latency":true,"pass_memory":true}
//! ```
//!
//! Exit code 0 when p99 latency < 15 ms and RSS < 120 MB (122880 KB).

use std::env;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use cast_adapters::{Cs2GsiAdapter, Cs2GsiConfig, RocketLeagueSosAdapter, SosConfig};
use serde_json::json;

const MAX_SAMPLES_PER_TASK: usize = 200_000;
const LATENCY_P99_LIMIT_MS: f64 = 15.0;
const MEMORY_LIMIT_KB: u64 = 122_880; // 120 MB

fn arg_value(args: &[String], flag: &str) -> Option<String> {
    args.windows(2)
        .find(|pair| pair[0] == flag)
        .map(|pair| pair[1].clone())
}

fn read_rss_kb() -> u64 {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|text| {
            text.lines()
                .find(|line| line.starts_with("VmRSS:"))
                .and_then(|line| line.split_whitespace().nth(1))
                .and_then(|value| value.parse::<u64>().ok())
        })
        .unwrap_or(0)
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let index = (((sorted.len() as f64 - 1.0) * p).round() as usize).min(sorted.len() - 1);
    sorted[index]
}

fn round_ms(value_ms: f64) -> f64 {
    (value_ms * 1_000.0).round() / 1_000.0
}

#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let matches: usize = arg_value(&args, "--matches")
        .and_then(|v| v.parse().ok())
        .unwrap_or(4)
        .max(1);
    let seconds: f64 = arg_value(&args, "--seconds")
        .and_then(|v| v.parse::<f64>().ok())
        .unwrap_or(3.0)
        .clamp(0.05, 1800.0);
    let fixtures_dir = arg_value(&args, "--fixtures")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures"));

    let rl_path = fixtures_dir.join("rl_ot_match.jsonl");
    let cs2_path = fixtures_dir.join("cs2_gsi_match.json");
    let rl_lines: Vec<String> = std::fs::read_to_string(&rl_path)
        .unwrap_or_else(|e| panic!("cannot read {}: {e}", rl_path.display()))
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(str::to_string)
        .collect();
    let cs2_raw: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(&cs2_path)
            .unwrap_or_else(|e| panic!("cannot read {}: {e}", cs2_path.display())),
    )
    .expect("cs2 fixture is valid JSON");
    let cs2_payloads: Vec<String> = cs2_raw["steps"]
        .as_array()
        .expect("cs2 fixture has steps")
        .iter()
        .map(|step| step["payload"].to_string())
        .collect();
    assert!(!rl_lines.is_empty(), "rl fixture is empty");
    assert!(!cs2_payloads.is_empty(), "cs2 fixture is empty");

    let rl_lines = Arc::new(rl_lines);
    let cs2_payloads = Arc::new(cs2_payloads);
    let deadline = Instant::now() + Duration::from_secs_f64(seconds);

    let mut handles = Vec::new();
    for i in 0..matches {
        let rl = rl_lines.clone();
        let cs2 = cs2_payloads.clone();
        handles.push(tokio::spawn(async move {
            let mut latencies_us: Vec<f64> = Vec::with_capacity(100_000);
            let mut max_us: f64 = 0.0;
            let mut updates: u64 = 0;
            let mut now_ms: i64 = 1_000_000;

            if i % 2 == 0 {
                let config = SosConfig {
                    match_id: format!("sim-rl-{i}"),
                    regulation_seconds: 300,
                    countdown_seconds: 0,
                    ..SosConfig::default()
                };
                let mut adapter = RocketLeagueSosAdapter::new(config);
                let mut index = 0usize;
                while Instant::now() < deadline {
                    let text = &rl[index % rl.len()];
                    index += 1;
                    now_ms += 1;
                    let start = Instant::now();
                    let messages = adapter.handle_message(text, now_ms);
                    let us = start.elapsed().as_secs_f64() * 1e6;
                    std::hint::black_box(messages.len());
                    if latencies_us.len() < MAX_SAMPLES_PER_TASK {
                        latencies_us.push(us);
                    }
                    if us > max_us {
                        max_us = us;
                    }
                    updates += 1;
                    if updates % 128 == 0 {
                        tokio::task::yield_now().await;
                    }
                }
            } else {
                let config = Cs2GsiConfig {
                    match_id: format!("sim-cs2-{i}"),
                    ..Cs2GsiConfig::default()
                };
                let mut adapter = Cs2GsiAdapter::new(config);
                let mut index = 0usize;
                while Instant::now() < deadline {
                    let payload = &cs2[index % cs2.len()];
                    index += 1;
                    now_ms += 1;
                    let start = Instant::now();
                    let messages = adapter.handle_payload(payload, now_ms).unwrap_or_default();
                    let us = start.elapsed().as_secs_f64() * 1e6;
                    std::hint::black_box(messages.len());
                    if latencies_us.len() < MAX_SAMPLES_PER_TASK {
                        latencies_us.push(us);
                    }
                    if us > max_us {
                        max_us = us;
                    }
                    updates += 1;
                    if updates % 128 == 0 {
                        tokio::task::yield_now().await;
                    }
                }
            }
            (latencies_us, max_us, updates, read_rss_kb())
        }));
    }

    let mut all_samples: Vec<f64> = Vec::new();
    let mut max_us: f64 = 0.0;
    let mut total_updates: u64 = 0;
    let mut rss_kb: u64 = 0;
    for handle in handles {
        match handle.await {
            Ok((samples, task_max, updates, task_rss)) => {
                all_samples.extend(samples);
                if task_max > max_us {
                    max_us = task_max;
                }
                total_updates += updates;
                if task_rss > rss_kb {
                    rss_kb = task_rss;
                }
            }
            Err(err) => {
                eprintln!("fleet-sim worker failed: {err}");
                std::process::exit(2);
            }
        }
    }
    if rss_kb == 0 {
        rss_kb = read_rss_kb();
    }
    all_samples.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let p50_ms = percentile(&all_samples, 0.50) / 1000.0;
    let p99_ms = percentile(&all_samples, 0.99) / 1000.0;
    let max_ms = max_us / 1000.0;
    let pass_latency = p99_ms < LATENCY_P99_LIMIT_MS;
    let pass_memory = rss_kb < MEMORY_LIMIT_KB;

    let report = json!({
        "matches": matches,
        "seconds": round_ms(seconds),
        "updates": total_updates,
        "p50_ms": round_ms(p50_ms),
        "p99_ms": round_ms(p99_ms),
        "max_ms": round_ms(max_ms),
        "rss_kb": rss_kb,
        "pass_latency": pass_latency,
        "pass_memory": pass_memory,
    });
    println!("{report}");
    if pass_latency && pass_memory {
        std::process::exit(0);
    }
    std::process::exit(1);
}
