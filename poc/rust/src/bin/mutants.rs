//! 仮説2の測定。brick/math の mutant を、新プロセス方式・使い回し方式・fork 方式でそれぞれ1件ずつ順に実行する。
//!
//!   mutants --covmap MAP.json --meta META.json --src DIR --out RESULT.json [--runs 5] [--seed N] [--max 500]
//!           [--only ID,ID..] -- <php のコマンドライン> <worker.php>
//!
//! - 対象の mutant は、テストが通る行(MAP)にあるもの。--max を超えたら --seed で選ぶ。
//! - mutant 1件には、その行を通るテストだけを、テスト一式の順で実行する。
//! - 基準時間は、最初に常駐ワーカーのウォームアップで測った、テストごとの時間。3方式で同じ値を使う。
//!   テストごとの上限は 基準時間 × 10 + 1 秒。
//! - 新プロセス方式: mutant ごとに php を起動する(対象コードは読み込まず、オートロードに任せる。ウォームアップなし)。
//! - 使い回し方式: 常駐ワーカー1つの中で mutant を切り替える。ワーカーが timeout や fatal error などで
//!   終わったら、再起動(ウォームアップを含む)して次から続ける。
//! - fork 方式: ウォームアップ済みの常駐ワーカーが fork し、子で1件実行して結果をソケットで返す。
//!   親が止まったら再起動してウォームアップし直す。
//! - 止まらないテストは、3方式とも mutant を実行するプロセスがテストごとの pcntl_alarm(ceil(上限)) で
//!   SIGALRM により終わる。Rust 側は、上限の合計 + 5 秒を全方式で同じ予備の待ち時間にする。
//! - 時間は、ワーカーの起動とウォームアップを含む、方式ごとの全件の合計。

use ptest_poc::worker::{RecvError, Worker};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::time::{Duration, Instant};

struct Ctx {
    php: Vec<String>,
    worker: String,
    src: String,
    limits: Vec<f64>,
}

struct Target {
    id: u64,
    tests: Vec<usize>,
}

impl Ctx {
    fn cmd(&self, preload: bool) -> Vec<String> {
        let mut c = self.php.clone();
        c.push(self.worker.clone());
        c.push("brick".into());
        c.push("--src".into());
        c.push(self.src.clone());
        if !preload {
            c.push("--no-preload".into());
            c.push("--no-test-list".into());
        }
        c
    }

    fn req(&self, cmd: &str, t: &Target) -> Value {
        let limits: Vec<f64> = t.tests.iter().map(|i| self.limits[*i]).collect();
        json!({"cmd": cmd, "id": t.id, "tests": t.tests, "limits": limits})
    }

    fn deadline(&self, t: &Target, extra: f64) -> Duration {
        Duration::from_secs_f64(t.tests.iter().map(|i| self.limits[*i]).sum::<f64>() + extra)
    }

    /// 常駐ワーカーを起動してウォームアップする。
    fn resident(&self) -> Worker {
        let mut w = Worker::spawn(&self.cmd(true));
        w.recv(Duration::from_secs(60)).expect("ready");
        let r = w.request(&json!({"cmd": "warmup"}), Duration::from_secs(120)).expect("warmup");
        assert_eq!(r["failed"].as_u64(), Some(0), "ウォームアップでテストが失敗した");
        w
    }
}

/// Rust 側の待ち時間の上限(全方式で同じ)。通常は php 側の pcntl_alarm が先に止める。
const BACKSTOP: f64 = 5.0;

/// 応答を判定にする。戻り値の bool は、ワーカーがもう使えないかどうか。
/// 応答せずに終わったプロセスは、SIGALRM(14)で終わっていれば timeout、それ以外は abnormal_exit。
fn verdict_of(res: Result<Value, RecvError>, id: u64, w: &mut Worker) -> (Value, bool) {
    match res {
        Ok(v) => {
            let dead = v["reason"] == "fatal";
            (v, dead)
        }
        Err(RecvError::Timeout) => {
            w.kill();
            (json!({"id": id, "verdict": "killed", "reason": "timeout", "ran": null, "stopped_by": "rust_backstop"}), true)
        }
        Err(RecvError::Closed) => {
            let sig = w.wait_signal();
            let reason = if sig == Some(14) { "timeout" } else { "abnormal_exit" };
            (json!({"id": id, "verdict": "killed", "reason": reason, "ran": null, "signal": sig, "stopped_by": "process_exit"}), true)
        }
    }
}

fn run_new(ctx: &Ctx, targets: &[Target]) -> (f64, Vec<Value>, BTreeMap<String, u64>) {
    let t0 = Instant::now();
    let mut out = Vec::new();
    for t in targets {
        let m0 = Instant::now();
        let mut w = Worker::spawn(&ctx.cmd(false));
        let res = match w.recv(Duration::from_secs(60)) {
            Ok(_) => w.request(&ctx.req("mutant", t), ctx.deadline(t, BACKSTOP)),
            Err(e) => Err(e),
        };
        let (mut v, dead) = verdict_of(res, t.id, &mut w);
        if dead {
            w.kill();
        } else {
            w.quit();
        }
        v["wall_seconds"] = json!(m0.elapsed().as_secs_f64());
        out.push(v);
    }
    (t0.elapsed().as_secs_f64(), out, BTreeMap::new())
}

fn run_resident(ctx: &Ctx, targets: &[Target], cmd: &str) -> (f64, Vec<Value>, BTreeMap<String, u64>) {
    let t0 = Instant::now();
    let mut out = Vec::new();
    let mut stops: BTreeMap<String, u64> = BTreeMap::new();
    let mut w = ctx.resident();
    for t in targets {
        let m0 = Instant::now();
        let res = w.request(&ctx.req(cmd, t), ctx.deadline(t, BACKSTOP));
        let (mut v, dead) = match (cmd, res) {
            // fork 方式では、親が応答しないのは親が止まったことを意味する。mutant の判定は付けない。
            ("fork", Err(e)) => (json!({"id": t.id, "verdict": null, "reason": "parent_stopped", "error": format!("{e:?}")}), true),
            // fork 方式で子が fatal error などで終わっても、親は使い続けられる。
            ("fork", Ok(v)) => (v, false),
            (_, r) => verdict_of(r, t.id, &mut w),
        };
        if dead {
            let why = v["reason"].as_str().unwrap_or("unknown").to_string();
            *stops.entry(why).or_insert(0) += 1;
            v["worker_restarted"] = json!(true);
            w.kill();
            w = ctx.resident();
        }
        v["wall_seconds"] = json!(m0.elapsed().as_secs_f64());
        out.push(v);
    }
    w.quit();
    (t0.elapsed().as_secs_f64(), out, stops)
}

fn xorshift(state: &mut u64) -> u64 {
    *state ^= *state << 13;
    *state ^= *state >> 7;
    *state ^= *state << 17;
    *state
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let sep = args.iter().position(|a| a == "--").expect("-- の後に php のコマンドライン");
    let mut opt: HashMap<String, String> = HashMap::new();
    let mut i = 1;
    while i < sep {
        opt.insert(args[i].trim_start_matches("--").to_string(), args[i + 1].clone());
        i += 2;
    }
    let mut php: Vec<String> = args[sep + 1..].to_vec();
    let worker = php.pop().expect("worker.php");
    let runs: usize = opt.get("runs").map_or(5, |s| s.parse().unwrap());
    let seed: u64 = opt.get("seed").map_or(20261126, |s| s.parse().unwrap());
    let max: usize = opt.get("max").map_or(500, |s| s.parse().unwrap());
    let covmap: Value = serde_json::from_str(&std::fs::read_to_string(&opt["covmap"]).unwrap()).unwrap();
    let meta: Value = serde_json::from_str(&std::fs::read_to_string(&opt["meta"]).unwrap()).unwrap();

    // 基準時間とテストの番号。
    let mut ctx = Ctx { php, worker, src: opt["src"].clone(), limits: vec![] };
    let mut w = Worker::spawn(&ctx.cmd(true));
    let ready = w.recv(Duration::from_secs(60)).expect("ready");
    let names: Vec<String> = ready["tests"].as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_string()).collect();
    let warm = w.request(&json!({"cmd": "warmup"}), Duration::from_secs(120)).expect("warmup");
    w.quit();
    let base: Vec<f64> = warm["base"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect();
    ctx.limits = base.iter().map(|b| b * 10.0 + 1.0).collect();

    // 行 → その行を通るテスト(テスト一式の順)。
    let mut line_tests: HashMap<String, Vec<usize>> = HashMap::new();
    for (ti, name) in names.iter().enumerate() {
        for l in covmap["tests"][name].as_array().expect("covmap のテスト名") {
            line_tests.entry(l.as_str().unwrap().to_string()).or_default().push(ti);
        }
    }
    let mut candidates: Vec<Target> = meta["mutants"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|m| {
            let key = format!("{}:{}", m["file"].as_str().unwrap(), m["line"]);
            line_tests.get(&key).map(|ts| Target { id: m["id"].as_u64().unwrap(), tests: ts.clone() })
        })
        .collect();
    let on_covered = candidates.len();
    let sampled = on_covered > max;
    if sampled {
        let mut st = seed.max(1);
        for k in (1..candidates.len()).rev() {
            let j = (xorshift(&mut st) % (k as u64 + 1)) as usize;
            candidates.swap(k, j);
        }
        candidates.truncate(max);
        candidates.sort_by_key(|t| t.id);
    }
    if let Some(only) = opt.get("only") {
        let ids: Vec<u64> = only.split(',').map(|s| s.parse().unwrap()).collect();
        candidates.retain(|t| ids.contains(&t.id));
    }
    let targets = candidates;
    eprintln!("h2: mutants on covered lines={on_covered}, selected={}, sampled={sampled}", targets.len());

    let methods = ["new_process", "reuse", "fork"];
    let mut results: BTreeMap<&str, Vec<Value>> = BTreeMap::new();
    for r in 0..runs {
        for m in methods {
            let (secs, verdicts, stops) = match m {
                "new_process" => run_new(&ctx, &targets),
                "reuse" => run_resident(&ctx, &targets, "mutant"),
                _ => run_resident(&ctx, &targets, "fork"),
            };
            let killed = verdicts.iter().filter(|v| v["verdict"] == "killed").count();
            eprintln!("run {} {m:<11} {secs:.3} s killed={killed}/{} stops={stops:?}", r + 1, verdicts.len());
            results.entry(m).or_default().push(json!({
                "run": r + 1, "total_seconds": secs, "per_mutant_seconds": secs / targets.len() as f64,
                "worker_stops": stops, "verdicts": verdicts,
            }));
        }
    }

    // 集計。
    let n = targets.len() as f64;
    let killed_of = |run: &Value| -> Vec<Option<bool>> {
        run["verdicts"].as_array().unwrap().iter().map(|v| v["verdict"].as_str().map(|s| s == "killed")).collect()
    };
    let mismatch = |a: &Value, b: &Value| -> Vec<u64> {
        killed_of(a).iter().zip(killed_of(b)).zip(targets.iter()).filter(|((x, y), _)| **x != *y).map(|(_, t)| t.id).collect()
    };
    let mut summary = serde_json::Map::new();
    for m in methods {
        let mut totals: Vec<f64> = results[m].iter().map(|r| r["total_seconds"].as_f64().unwrap()).collect();
        totals.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let med = if totals.len() % 2 == 1 { totals[totals.len() / 2] } else { (totals[totals.len() / 2 - 1] + totals[totals.len() / 2]) / 2.0 };
        // 回によって判定が変わった mutant。
        let first = &results[m][0];
        let mut unstable: Vec<u64> = Vec::new();
        for r in &results[m][1..] {
            for id in mismatch(first, r) {
                if !unstable.contains(&id) {
                    unstable.push(id);
                }
            }
        }
        unstable.sort();
        let reasons: BTreeMap<String, usize> = first["verdicts"].as_array().unwrap().iter().fold(BTreeMap::new(), |mut acc, v| {
            *acc.entry(v["reason"].as_str().unwrap_or("survived").to_string()).or_insert(0) += 1;
            acc
        });
        summary.insert(m.to_string(), json!({
            "total_seconds_median": med, "total_seconds_min": totals[0], "total_seconds_max": totals[totals.len() - 1],
            "per_mutant_seconds_median": med / n, "per_mutant_seconds_min": totals[0] / n, "per_mutant_seconds_max": totals[totals.len() - 1] / n,
            "killed_run1": first["verdicts"].as_array().unwrap().iter().filter(|v| v["verdict"] == "killed").count(),
            "reasons_run1": reasons,
            "unstable_across_runs": unstable,
        }));
    }
    let fork_vs_new = mismatch(&results["fork"][0], &results["new_process"][0]);
    let reuse_vs_new = mismatch(&results["reuse"][0], &results["new_process"][0]);
    let fork_med = summary["fork"]["per_mutant_seconds_median"].as_f64().unwrap();
    let new_med = summary["new_process"]["per_mutant_seconds_median"].as_f64().unwrap();
    let pass = fork_vs_new.is_empty() && fork_med <= new_med / 2.0;
    let result = json!({
        "hypothesis": 2,
        "mutants_on_covered_lines": on_covered,
        "selected": targets.len(),
        "sampled": sampled,
        "seed": seed,
        "max": max,
        "mutant_ids": targets.iter().map(|t| t.id).collect::<Vec<_>>(),
        "tests_per_mutant": targets.iter().map(|t| t.tests.len()).collect::<Vec<_>>(),
        "base_seconds_per_test": base,
        "limit_rule": "基準時間 × 10 + 1 秒(テストごと)",
        "runs": runs,
        "summary": summary,
        "fork_vs_new_mismatch_run1": fork_vs_new,
        "reuse_vs_new_mismatch_run1": reuse_vs_new,
        "fork_to_new_ratio": fork_med / new_med,
        "pass": pass,
        "results": results,
    });
    std::fs::write(&opt["out"], serde_json::to_string_pretty(&result).unwrap()).unwrap();
    eprintln!(
        "h2: fork/new per-mutant {:.4}/{:.4} s ratio {:.3}, fork-vs-new mismatches {}, reuse-vs-new mismatches {} => {}",
        fork_med, new_med, fork_med / new_med, fork_vs_new.len(), reuse_vs_new.len(), if pass { "PASS" } else { "FAIL" }
    );
}
