//! 仮説3の測定。php ワーカー1つで、生成コードの5万件のテストを再起動なしに連続実行する。
//!
//!   memrun --out RESULT.json --cov-out COVERAGE.tsv -- <php のコマンドライン> <worker.php> gen --src DIR
//!
//! テスト1件ごとにワーカーから通過記録を受け取り、ファイルに追記する(1行 = テスト番号 TAB 通過記録の ID をカンマ区切り)。
//! 1000件ごとに、ワーカーの memory_get_usage(false/true)、ワーカーの RSS(Rust 側から /proc/<pid>/status)、
//! Rust 側の RSS を記録する。最後にカバレッジのファイルの大きさを記録する。

use ptest_poc::worker::{rss_kb, Worker};
use serde_json::json;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::time::{Duration, Instant};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let sep = args.iter().position(|a| a == "--").expect("-- の後に php のコマンドライン");
    let mut out = None;
    let mut cov_out = None;
    let mut i = 1;
    while i < sep {
        match args[i].as_str() {
            "--out" => out = Some(args[i + 1].clone()),
            "--cov-out" => cov_out = Some(args[i + 1].clone()),
            a => panic!("未知の引数: {a}"),
        }
        i += 2;
    }
    let out = out.expect("--out");
    let cov_out = cov_out.expect("--cov-out");
    let cmd: Vec<String> = args[sep + 1..].to_vec();

    let t0 = Instant::now();
    let mut w = Worker::spawn(&cmd);
    let long = Duration::from_secs(600);
    let ready = w.recv(long).expect("ready");
    let n = ready["tests"].as_array().unwrap().len();
    let reported_pid = ready["pid"].as_u64().unwrap();
    let pid = w.pid.to_string();
    let mut cov = BufWriter::new(File::create(&cov_out).unwrap());
    let mut points = Vec::new();
    let mut failed = 0usize;
    for t in 0..n {
        let r = w.request(&json!({"cmd": "run", "i": t}), long).expect("run");
        if !r["ok"].as_bool().unwrap() {
            failed += 1;
        }
        let ids: Vec<String> = r["cov"].as_array().unwrap().iter().map(|v| v.to_string()).collect();
        writeln!(cov, "{t}\t{}", ids.join(",")).unwrap();
        if (t + 1) % 1000 == 0 {
            let m = w.request(&json!({"cmd": "mem"}), long).expect("mem");
            points.push(json!({
                "tests_done": t + 1,
                "memory_get_usage_false": m["mem"],
                "memory_get_usage_true": m["mem_real"],
                "worker_rss_kb": rss_kb(&pid),
                "worker_rss_kb_self_reported": m["rss_kb"],
                "worker_pid": m["pid"],
                "rust_rss_kb": rss_kb("self"),
            }));
        }
    }
    cov.flush().unwrap();
    drop(cov);
    let elapsed = t0.elapsed().as_secs_f64();
    w.quit();
    let disk = std::fs::metadata(&cov_out).unwrap().len();

    let base = points[0]["memory_get_usage_false"].as_f64().unwrap();
    let max_after = points[1..].iter().map(|p| p["memory_get_usage_false"].as_f64().unwrap()).fold(f64::MIN, f64::max);
    let growth = max_after / base - 1.0;
    let pids_same = points.iter().all(|p| p["worker_pid"].as_u64() == Some(reported_pid));
    let result = json!({
        "hypothesis": 3,
        "tests": n,
        "failed": failed,
        "points": points,
        "worker_pid": reported_pid,
        "worker_pid_same_throughout": pids_same,
        "coverage_file_bytes": disk,
        "coverage_format": "1行 = テスト番号 TAB 通過記録の ID(カンマ区切り)",
        "elapsed_seconds": elapsed,
        "base_memory_get_usage_false_at_1000": base,
        "max_memory_get_usage_false_after_1000": max_after,
        "growth_ratio": growth,
        "pass": growth <= 0.10 && pids_same,
    });
    std::fs::write(&out, serde_json::to_string_pretty(&result).unwrap()).unwrap();
    eprintln!(
        "h3: tests={n} failed={failed} points={} pid_same={pids_same} base={base} max_after={max_after} growth={:.4} disk={disk} => {}",
        result["points"].as_array().unwrap().len(),
        growth,
        if result["pass"].as_bool().unwrap() { "PASS" } else { "FAIL" }
    );
}
