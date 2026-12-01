//! 仮説2の追加の計測。brick/math の mutant を、次の条件でそれぞれ1件ずつ順に実行する(bin/h2-followup-run)。
//!
//!   h2_followup --covmap MAP.json --meta META.json --src DIR --out RESULT.json [--runs 5] [--only ID,ID..]
//!               -- <php のコマンドライン(OPcache あり)> <worker.php> -- <php のコマンドライン(OPcache を CLI で無効)>
//!
//! 方式:
//! - new_process: mutant ごとに php を起動する(bin/mutants の新プロセス方式と同じ)。
//! - fork_warm: テスト一式を1回実行し終えた常駐ワーカーから fork する(bin/mutants の fork 方式と同じ)。
//! - fork_loadonly: 計装済みコードの全ファイルとテストの定義を読み込んだだけで、テストを1件も実行していない
//!   常駐ワーカーから fork する。親が止まったら、読み込みだけをし直す。
//!
//! 上限:
//! - long: テストごとに 基準時間 × 10 + 1 秒。php 側の pcntl_alarm(ceil(上限)) で止める(bin/mutants と同じ)。
//! - short: テストごとに 基準時間 × 10 + 0.1 秒。php はテストの開始と終了を Rust に知らせ、Rust は
//!   上限 + SHORT_SLACK を過ぎても終わらないテストを実行しているプロセス(新プロセス方式のプロセス、fork の子)を
//!   SIGKILL で止める。pcntl_alarm は ceil(上限) + ALARM_EXTRA 秒にして、Rust が止められなかったときの予備にする。
//!
//! 基準時間は、最初に別の常駐ワーカー(OPcache あり)のウォームアップで1回測り、全ての条件で同じ値を使う。
//! 計測するワーカーは、そのワーカーとは別に起動するので、読み込みだけの fork 方式の親はテストを実行していない。

use ptest_poc::followup::{median, outcome, outcome_changes, timeout_ids, verdict_mismatches, wall_sum, BTreeSet};
use ptest_poc::worker::{RecvError, Worker};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::time::{Duration, Instant};

unsafe extern "C" {
    fn kill(pid: i32, sig: i32) -> i32;
}

/// fork の子のように、Rust が起動していないプロセスを SIGKILL で止める。
fn kill_pid(pid: u32) {
    // SAFETY: libc の kill(2) を呼ぶだけで、メモリには触れない。
    unsafe {
        kill(pid as i32, 9);
    }
}

/// Rust 側の待ち時間の予備(bin/mutants と同じ)。
const BACKSTOP: f64 = 5.0;
/// short の上限で、Rust がテストの開始を受け取ってから kill するまでに上限に足す余裕(秒)。
const SHORT_SLACK: f64 = 0.01;
/// short の上限で、pcntl_alarm に足す秒数。
const ALARM_EXTRA: u64 = 3;

#[derive(Clone, Copy, PartialEq)]
enum Limit {
    Long,
    Short,
}

#[derive(Clone, Copy, PartialEq)]
enum Method {
    New,
    ForkWarm,
    ForkLoadOnly,
}

struct Cond {
    key: &'static str,
    limit: Limit,
    opcache: bool,
    method: Method,
}

const CONDS: [Cond; 8] = [
    Cond { key: "long/new_process", limit: Limit::Long, opcache: true, method: Method::New },
    Cond { key: "long/fork_warm", limit: Limit::Long, opcache: true, method: Method::ForkWarm },
    Cond { key: "long/fork_loadonly", limit: Limit::Long, opcache: true, method: Method::ForkLoadOnly },
    Cond { key: "short/new_process", limit: Limit::Short, opcache: true, method: Method::New },
    Cond { key: "short/fork_warm", limit: Limit::Short, opcache: true, method: Method::ForkWarm },
    Cond { key: "short/fork_loadonly", limit: Limit::Short, opcache: true, method: Method::ForkLoadOnly },
    Cond { key: "short_noopcache/new_process", limit: Limit::Short, opcache: false, method: Method::New },
    Cond { key: "short_noopcache/fork_loadonly", limit: Limit::Short, opcache: false, method: Method::ForkLoadOnly },
];

struct Ctx {
    php_on: Vec<String>,
    php_off: Vec<String>,
    worker: String,
    src: String,
    base: Vec<f64>,
}

struct Target {
    id: u64,
    tests: Vec<usize>,
}

impl Ctx {
    fn cmd(&self, opcache: bool, preload: bool) -> Vec<String> {
        let mut c = if opcache { self.php_on.clone() } else { self.php_off.clone() };
        c.extend([self.worker.clone(), "brick".into(), "--src".into(), self.src.clone()]);
        if !preload {
            c.extend(["--no-preload".into(), "--no-test-list".into()]);
        }
        c
    }

    fn limits(&self, t: &Target, limit: Limit) -> Vec<f64> {
        let add = if limit == Limit::Long { 1.0 } else { 0.1 };
        t.tests.iter().map(|i| self.base[*i] * 10.0 + add).collect()
    }

    fn req(&self, cmd: &str, t: &Target, limit: Limit) -> Value {
        let mut r = json!({"cmd": cmd, "id": t.id, "tests": t.tests, "limits": self.limits(t, limit)});
        if limit == Limit::Short {
            r["progress"] = json!(true);
            r["alarm_extra"] = json!(ALARM_EXTRA);
        }
        r
    }

    fn backstop(&self, t: &Target, limit: Limit) -> Duration {
        Duration::from_secs_f64(self.limits(t, limit).iter().sum::<f64>() + BACKSTOP)
    }

    /// 常駐ワーカーを起動する。warm なら、テスト一式を1回実行する。起動と読み込み、ウォームアップの時間を返す。
    fn resident(&self, opcache: bool, warm: bool) -> (Worker, Value) {
        let t0 = Instant::now();
        let mut w = Worker::spawn(&self.cmd(opcache, true));
        w.recv(Duration::from_secs(60)).expect("ready");
        let load = t0.elapsed().as_secs_f64();
        let mut warmup = None;
        if warm {
            let t1 = Instant::now();
            let r = w.request(&json!({"cmd": "warmup"}), Duration::from_secs(120)).expect("warmup");
            assert_eq!(r["failed"].as_u64(), Some(0), "ウォームアップでテストが失敗した");
            warmup = Some(t1.elapsed().as_secs_f64());
        }
        (w, json!({"load_seconds": load, "warmup_seconds": warmup}))
    }
}

/// Rust が止めたテストの記録。
struct Killed {
    k: u64,
    limit: f64,
    elapsed: f64,
}

/// short の上限で指示を送り、応答を待つ。テストの開始と終了の知らせを見て、上限を過ぎたテストのプロセスを止める。
/// 新プロセス方式でプロセスを止めたら、応答は待たずに Err(Closed) を返す。fork 方式では、子が止まった後の親の応答を待つ。
fn await_short(w: &mut Worker, req: &Value, backstop: Duration, fork: bool) -> (Result<Value, RecvError>, Option<Killed>) {
    if !w.send(req) {
        return (Err(RecvError::Closed), None);
    }
    let mut until_backstop = Instant::now() + backstop;
    // (pid, 期限, テストの番号, 上限, 開始を受け取った時刻)
    let mut running: Option<(u32, Instant, u64, f64, Instant)> = None;
    let mut killed = None;
    loop {
        let until = running.as_ref().map_or(until_backstop, |r| r.1);
        match w.recv(until.saturating_duration_since(Instant::now())) {
            Ok(v) if v.get("progress").is_some() => {
                if v["progress"] == "start" {
                    let limit = v["limit"].as_f64().expect("limit");
                    let now = Instant::now();
                    let pid = v["pid"].as_u64().expect("pid") as u32;
                    running = Some((pid, now + Duration::from_secs_f64(limit + SHORT_SLACK), v["k"].as_u64().unwrap(), limit, now));
                } else {
                    running = None;
                }
            }
            Ok(v) => return (Ok(v), killed),
            Err(RecvError::Timeout) => match running.take() {
                Some((pid, _, k, limit, start)) => {
                    kill_pid(pid);
                    killed = Some(Killed { k, limit, elapsed: start.elapsed().as_secs_f64() });
                    if !fork {
                        return (Err(RecvError::Closed), killed);
                    }
                    until_backstop = Instant::now() + Duration::from_secs_f64(BACKSTOP);
                }
                None => return (Err(RecvError::Timeout), killed),
            },
            Err(RecvError::Closed) => return (Err(RecvError::Closed), killed),
        }
    }
}

fn killed_json(id: u64, k: &Killed) -> Value {
    json!({"id": id, "verdict": "killed", "reason": "timeout", "ran": null, "stopped_by": "rust_kill",
           "test_k": k.k, "limit": k.limit, "killed_after": k.elapsed})
}

/// timeout の止まり方を記録する(既に stopped_by があるものはそのまま)。
fn tag_timeout(v: &mut Value) {
    if v["reason"] == "timeout" && v.get("stopped_by").is_none() {
        v["stopped_by"] = json!(if v["signal"] == 14 { "sigalrm" } else { "php_measured" });
    }
}

fn run_new(ctx: &Ctx, c: &Cond, targets: &[Target]) -> (f64, Vec<Value>, Value) {
    let t0 = Instant::now();
    let mut out = Vec::new();
    for t in targets {
        let m0 = Instant::now();
        let mut w = Worker::spawn(&ctx.cmd(c.opcache, false));
        let ready = w.recv(Duration::from_secs(60));
        let (res, killed) = match (ready, c.limit) {
            (Err(e), _) => (Err(e), None),
            (Ok(_), Limit::Long) => (w.request(&ctx.req("mutant", t, c.limit), ctx.backstop(t, c.limit)), None),
            (Ok(_), Limit::Short) => await_short(&mut w, &ctx.req("mutant", t, c.limit), ctx.backstop(t, c.limit), false),
        };
        let mut v = match (killed, res) {
            (Some(k), _) => {
                w.kill();
                killed_json(t.id, &k)
            }
            (None, Ok(v)) => {
                if v["reason"] == "fatal" {
                    w.kill();
                } else {
                    w.quit();
                }
                v
            }
            (None, Err(RecvError::Timeout)) => {
                w.kill();
                json!({"id": t.id, "verdict": "killed", "reason": "timeout", "ran": null, "stopped_by": "rust_backstop"})
            }
            (None, Err(RecvError::Closed)) => {
                let sig = w.wait_signal();
                let reason = if sig == Some(14) { "timeout" } else { "abnormal_exit" };
                json!({"id": t.id, "verdict": "killed", "reason": reason, "ran": null, "signal": sig})
            }
        };
        tag_timeout(&mut v);
        v["wall_seconds"] = json!(m0.elapsed().as_secs_f64());
        out.push(v);
    }
    (t0.elapsed().as_secs_f64(), out, json!({"parent_starts": [], "parent_stops": 0}))
}

fn run_fork(ctx: &Ctx, c: &Cond, targets: &[Target]) -> (f64, Vec<Value>, Value) {
    let warm = c.method == Method::ForkWarm;
    let t0 = Instant::now();
    let mut out = Vec::new();
    let mut starts = Vec::new();
    let mut stops = 0u64;
    let (mut w, s) = ctx.resident(c.opcache, warm);
    starts.push(s);
    for t in targets {
        let m0 = Instant::now();
        let req = ctx.req("fork", t, c.limit);
        let (res, killed) = match c.limit {
            Limit::Long => (w.request(&req, ctx.backstop(t, c.limit)), None),
            Limit::Short => await_short(&mut w, &req, ctx.backstop(t, c.limit), true),
        };
        let mut v = match res {
            Ok(mut v) => {
                if let Some(k) = &killed {
                    // Rust が SIGKILL で止めた子。親は abnormal_exit(signal 9)として返すので、timeout に付け替える。
                    v["reason_from_parent"] = v["reason"].clone();
                    let kj = killed_json(t.id, k);
                    for key in ["reason", "stopped_by", "test_k", "limit", "killed_after"] {
                        v[key] = kj[key].clone();
                    }
                    v["verdict"] = json!("killed");
                }
                v
            }
            Err(e) => {
                stops += 1;
                w.kill();
                let (nw, s) = ctx.resident(c.opcache, warm);
                w = nw;
                starts.push(s);
                json!({"id": t.id, "verdict": null, "reason": "parent_stopped", "error": format!("{e:?}"), "worker_restarted": true})
            }
        };
        tag_timeout(&mut v);
        v["wall_seconds"] = json!(m0.elapsed().as_secs_f64());
        out.push(v);
    }
    w.quit();
    (t0.elapsed().as_secs_f64(), out, json!({"parent_starts": starts, "parent_stops": stops}))
}

/// コマンドラインの記録から、ホームディレクトリと Nix ストアのハッシュを省く。
fn strip_paths(s: &str) -> String {
    let home = std::env::var("HOME").unwrap_or_default();
    let mut s = if home.is_empty() { s.to_string() } else { s.replace(&home, "~") };
    while let Some(p) = s.find("/nix/store/") {
        let end = (p + "/nix/store/".len() + 33).min(s.len());
        s.replace_range(p..end, "<nix>/");
    }
    s
}

fn loadavg() -> String {
    std::fs::read_to_string("/proc/loadavg").unwrap_or_default().trim().to_string()
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let seps: Vec<usize> = args.iter().enumerate().filter(|(_, a)| *a == "--").map(|(i, _)| i).collect();
    assert_eq!(seps.len(), 2, "-- <php(OPcache あり)> <worker.php> -- <php(OPcache なし)>");
    let mut opt: HashMap<String, String> = HashMap::new();
    let mut i = 1;
    while i < seps[0] {
        opt.insert(args[i].trim_start_matches("--").to_string(), args[i + 1].clone());
        i += 2;
    }
    let mut php_on: Vec<String> = args[seps[0] + 1..seps[1]].to_vec();
    let worker = php_on.pop().expect("worker.php");
    let php_off: Vec<String> = args[seps[1] + 1..].to_vec();
    let runs: usize = opt.get("runs").map_or(5, |s| s.parse().unwrap());
    let covmap: Value = serde_json::from_str(&std::fs::read_to_string(&opt["covmap"]).unwrap()).unwrap();
    let meta: Value = serde_json::from_str(&std::fs::read_to_string(&opt["meta"]).unwrap()).unwrap();

    // 基準時間とテストの番号。計測に使うワーカーとは別のプロセスで測る。
    let mut ctx = Ctx { php_on, php_off, worker, src: opt["src"].clone(), base: vec![] };
    let measure_base = |ctx: &Ctx, opcache: bool| -> (Vec<String>, Vec<f64>) {
        let mut w = Worker::spawn(&ctx.cmd(opcache, true));
        let ready = w.recv(Duration::from_secs(60)).expect("ready");
        let names = ready["tests"].as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_string()).collect();
        let warm = w.request(&json!({"cmd": "warmup"}), Duration::from_secs(120)).expect("warmup");
        assert_eq!(warm["failed"].as_u64(), Some(0), "ウォームアップでテストが失敗した");
        w.quit();
        (names, warm["base"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect())
    };
    let (names, base) = measure_base(&ctx, true);
    ctx.base = base.clone();
    // 参考: OPcache なしで測った基準時間(上限には使わない)。
    let (_, base_noopcache) = measure_base(&ctx, false);

    // 対象の mutant(bin/mutants と同じ選び方。394件で 500件以下なので乱数での選択は無い)。
    let mut line_tests: HashMap<String, Vec<usize>> = HashMap::new();
    for (ti, name) in names.iter().enumerate() {
        for l in covmap["tests"][name].as_array().expect("covmap のテスト名") {
            line_tests.entry(l.as_str().unwrap().to_string()).or_default().push(ti);
        }
    }
    let mut targets: Vec<Target> = meta["mutants"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|m| {
            let key = format!("{}:{}", m["file"].as_str().unwrap(), m["line"]);
            line_tests.get(&key).map(|ts| Target { id: m["id"].as_u64().unwrap(), tests: ts.clone() })
        })
        .collect();
    assert!(targets.len() <= 500, "500件を超えた。選び方は bin/mutants を使う");
    if let Some(only) = opt.get("only") {
        let ids: Vec<u64> = only.split(',').map(|s| s.parse().unwrap()).collect();
        targets.retain(|t| ids.contains(&t.id));
    }
    let n = targets.len() as f64;
    eprintln!("h2-followup: selected={}", targets.len());

    let mut results: BTreeMap<&str, Vec<Value>> = BTreeMap::new();
    for r in 0..runs {
        for c in &CONDS {
            let la_before = loadavg();
            let (secs, verdicts, extra) = match c.method {
                Method::New => run_new(&ctx, c, &targets),
                _ => run_fork(&ctx, c, &targets),
            };
            let mut reasons: BTreeMap<String, usize> = BTreeMap::new();
            for v in &verdicts {
                *reasons.entry(outcome(v)).or_insert(0) += 1;
            }
            eprintln!("run {} {:<30} {secs:.3} s {reasons:?}", r + 1, c.key);
            results.entry(c.key).or_default().push(json!({
                "run": r + 1, "total_seconds": secs, "per_mutant_seconds": secs / n,
                "outcomes": reasons, "parent_starts": extra["parent_starts"], "parent_stops": extra["parent_stops"],
                "loadavg_before": la_before, "loadavg_after": loadavg(), "verdicts": verdicts,
            }));
        }
    }

    // 集計。
    let verdicts_of = |key: &str, r: usize| -> Vec<Value> { results[key][r]["verdicts"].as_array().unwrap().clone() };
    // タイムアウトを除いた合計で除く mutant: 全ての条件・全ての回で一度でもタイムアウトになったもの。
    let mut excluded: BTreeSet<u64> = BTreeSet::new();
    for c in &CONDS {
        for r in 0..runs {
            excluded.extend(timeout_ids(&verdicts_of(c.key, r)));
        }
    }
    let mut summary = serde_json::Map::new();
    for c in &CONDS {
        let rs = &results[c.key];
        let totals: Vec<f64> = rs.iter().map(|x| x["total_seconds"].as_f64().unwrap()).collect();
        let sums_ex: Vec<f64> = (0..runs).map(|r| wall_sum(&verdicts_of(c.key, r), &excluded)).collect();
        let mut unstable: BTreeSet<u64> = BTreeSet::new();
        for r in 1..runs {
            unstable.extend(outcome_changes(&verdicts_of(c.key, 0), &verdicts_of(c.key, r)).iter().map(|d| d.0));
        }
        let loads: Vec<f64> = rs.iter().flat_map(|x| x["parent_starts"].as_array().unwrap().iter().map(|s| s["load_seconds"].as_f64().unwrap())).collect();
        let warms: Vec<f64> = rs.iter().flat_map(|x| x["parent_starts"].as_array().unwrap().iter().filter_map(|s| s["warmup_seconds"].as_f64())).collect();
        summary.insert(c.key.to_string(), json!({
            "total_seconds": totals, "total_seconds_median": median(&totals),
            "per_mutant_seconds_median": median(&totals) / n,
            "without_timeouts_seconds": sums_ex, "without_timeouts_seconds_median": median(&sums_ex),
            "without_timeouts_per_mutant_median": median(&sums_ex) / (n - excluded.len() as f64),
            "outcomes_run1": rs[0]["outcomes"], "outcomes_by_run": rs.iter().map(|x| x["outcomes"].clone()).collect::<Vec<_>>(),
            "unstable_across_runs": unstable,
            "parent_load_seconds_median": if loads.is_empty() { Value::Null } else { json!(median(&loads)) },
            "parent_warmup_seconds_median": if warms.is_empty() { Value::Null } else { json!(median(&warms)) },
            "parent_starts_total": loads.len(),
            "parent_stops_total": rs.iter().map(|x| x["parent_stops"].as_u64().unwrap()).sum::<u64>(),
        }));
    }
    // 倍率: 比べる相手の新プロセス方式に対する、中央値どうしの比。
    let mut ratios = serde_json::Map::new();
    for (a, b) in [
        ("long/fork_warm", "long/new_process"), ("long/fork_loadonly", "long/new_process"),
        ("short/fork_warm", "short/new_process"), ("short/fork_loadonly", "short/new_process"),
        ("short_noopcache/fork_loadonly", "short_noopcache/new_process"),
        ("short_noopcache/new_process", "short/new_process"), ("short_noopcache/fork_loadonly", "short/new_process"),
        ("short/new_process", "long/new_process"),
    ] {
        let f = |k: &str, f: &str| summary[a][k].as_f64().unwrap() / summary[b][f].as_f64().unwrap();
        ratios.insert(format!("{a} / {b}"), json!({
            "total": f("total_seconds_median", "total_seconds_median"),
            "without_timeouts": f("without_timeouts_seconds_median", "without_timeouts_seconds_median"),
        }));
    }
    // 判定の不一致(全ての回)。
    let diffs = |a: &str, b: &str, by_reason: bool| -> Value {
        let per_run: Vec<Value> = (0..runs)
            .map(|r| {
                let (x, y) = (verdicts_of(a, r), verdicts_of(b, r));
                let d = if by_reason { outcome_changes(&x, &y) } else { verdict_mismatches(&x, &y) };
                json!(d.iter().map(|(id, p, q)| json!({"id": id, a: p, b: q})).collect::<Vec<_>>())
            })
            .collect();
        let mut ids: BTreeMap<u64, usize> = BTreeMap::new();
        for run in &per_run {
            for d in run.as_array().unwrap() {
                *ids.entry(d["id"].as_u64().unwrap()).or_insert(0) += 1;
            }
        }
        json!({"runs_with_difference_by_id": ids, "per_run": per_run})
    };
    let mut verdict_mismatch = serde_json::Map::new();
    for (a, b) in [
        ("long/fork_warm", "long/new_process"), ("long/fork_loadonly", "long/new_process"),
        ("short/fork_warm", "short/new_process"), ("short/fork_loadonly", "short/new_process"),
        ("short_noopcache/fork_loadonly", "short_noopcache/new_process"),
    ] {
        verdict_mismatch.insert(format!("{a} vs {b}"), diffs(a, b, false));
    }
    let mut outcome_change = serde_json::Map::new();
    for (a, b) in [
        ("long/new_process", "short/new_process"), ("long/fork_warm", "short/fork_warm"),
        ("long/fork_loadonly", "short/fork_loadonly"),
        ("short/new_process", "short_noopcache/new_process"), ("short/fork_loadonly", "short_noopcache/fork_loadonly"),
    ] {
        outcome_change.insert(format!("{a} vs {b}"), diffs(a, b, true));
    }
    let result = json!({
        "hypothesis": "2-followup",
        "php_opcache": ctx.php_on.iter().map(|s| strip_paths(s)).collect::<Vec<_>>().join(" "),
        "php_noopcache": ctx.php_off.iter().map(|s| strip_paths(s)).collect::<Vec<_>>().join(" "),
        "selected": targets.len(),
        "mutant_ids": targets.iter().map(|t| t.id).collect::<Vec<_>>(),
        "tests_per_mutant": targets.iter().map(|t| t.tests.len()).collect::<Vec<_>>(),
        "base_seconds_per_test": base,
        "base_seconds_per_test_noopcache_reference": base_noopcache,
        "limit_rules": {
            "long": "基準時間 × 10 + 1 秒(テストごと)。php の pcntl_alarm(ceil(上限)) で止める",
            "short": format!("基準時間 × 10 + 0.1 秒(テストごと)。Rust がテストの開始の知らせから 上限 + {SHORT_SLACK} 秒で SIGKILL。pcntl_alarm(ceil(上限) + {ALARM_EXTRA}) は予備"),
        },
        "runs": runs,
        "excluded_as_timeout": excluded,
        "summary": summary,
        "ratios": ratios,
        "verdict_mismatch_vs_new_process": verdict_mismatch,
        "outcome_change": outcome_change,
        "results": results,
    });
    std::fs::write(&opt["out"], serde_json::to_string_pretty(&result).unwrap()).unwrap();
    for (k, v) in &ratios {
        eprintln!("ratio {k}: {v}");
    }
    for (k, v) in &verdict_mismatch {
        eprintln!("mismatch {k}: {}", v["runs_with_difference_by_id"]);
    }
    for (k, v) in &outcome_change {
        eprintln!("change {k}: {}", v["runs_with_difference_by_id"]);
    }
}
