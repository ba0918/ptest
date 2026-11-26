//! ディレクトリの中の PHP ファイルを計装して、別のディレクトリに出力する。
//!
//!   instrument --mode cover|mutate|both --in DIR --out DIR --meta FILE [--exclude REL]...
//!
//! PHP 以外のファイルはそのままコピーする。パースに失敗したファイルと --exclude で指定したファイルは、
//! 元のソースをそのままコピーする。--meta には、ファイルごとのパースの結果、通過記録の一覧
//! (ID、ファイル、行)、mutant の一覧(ID、ファイル、行、元の演算子、置き換え後の演算子)を JSON で書く。
//! ファイルのパスは --in からの相対パスで記録する。

use ptest_poc::instrument::{instrument_file, Ids, Mode};
use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};

fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    let mut entries: Vec<_> = fs::read_dir(dir).expect("read_dir").map(|e| e.unwrap().path()).collect();
    entries.sort();
    for p in entries {
        if p.is_dir() {
            walk(&p, out);
        } else {
            out.push(p);
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mut mode = None;
    let mut input = None;
    let mut output = None;
    let mut meta = None;
    let mut exclude: Vec<String> = Vec::new();
    let mut i = 1;
    while i < args.len() {
        let v = args.get(i + 1).cloned();
        match args[i].as_str() {
            "--mode" => mode = v.as_deref().and_then(Mode::parse),
            "--in" => input = v.map(PathBuf::from),
            "--out" => output = v.map(PathBuf::from),
            "--meta" => meta = v.map(PathBuf::from),
            "--exclude" => exclude.push(v.expect("--exclude の値")),
            a => panic!("未知の引数: {a}"),
        }
        i += 2;
    }
    let mode = mode.expect("--mode cover|mutate|both");
    let input = input.expect("--in");
    let output = output.expect("--out");
    let meta = meta.expect("--meta");

    let mut files = Vec::new();
    walk(&input, &mut files);
    let mut ids = Ids::default();
    let mut file_reports = Vec::new();
    let mut without_probe = Vec::new();
    for path in files {
        let rel = path.strip_prefix(&input).unwrap().to_string_lossy().into_owned();
        let dest = output.join(&rel);
        fs::create_dir_all(dest.parent().unwrap()).unwrap();
        if path.extension().is_none_or(|e| e != "php") {
            fs::copy(&path, &dest).unwrap();
            continue;
        }
        let src = fs::read_to_string(&path).expect("UTF-8 の PHP ソース");
        let res = instrument_file(&src, &rel, mode, &mut ids);
        let excluded = exclude.contains(&rel);
        let instrumented = res.output.is_some() && !excluded;
        match (&res.output, excluded) {
            (Some(out), false) => fs::write(&dest, out).unwrap(),
            _ => fs::write(&dest, &src).unwrap(),
        }
        without_probe.extend(res.mutants_without_probe.iter().copied());
        file_reports.push(json!({
            "file": rel,
            "parse_ok": res.parse_errors.is_empty(),
            "parse_errors": res.parse_errors,
            "instrumented": instrumented,
            "excluded": excluded,
        }));
    }
    // 計装から外したファイルの通過記録と mutant は一覧から除く。
    let skipped: Vec<String> = file_reports
        .iter()
        .filter(|f| !f["instrumented"].as_bool().unwrap())
        .map(|f| f["file"].as_str().unwrap().to_string())
        .collect();
    ids.probes.retain(|p| !skipped.contains(&p.file));
    ids.mutants.retain(|m| !skipped.contains(&m.file));

    let mode_name = match mode {
        Mode::Cover => "cover",
        Mode::Mutate => "mutate",
        Mode::Both => "both",
    };
    let report = json!({
        "mode": mode_name,
        "parser": "php-rs-parser 0.29.1 (PhpVersion::Php85)",
        "files": file_reports,
        "probes": ids.probes,
        "mutants": ids.mutants,
        "mutants_without_probe": without_probe,
    });
    fs::create_dir_all(meta.parent().unwrap()).unwrap();
    fs::write(&meta, serde_json::to_string(&report).unwrap()).unwrap();
    eprintln!(
        "instrument: mode={mode_name} files={} parse_failed={} probes={} mutants={} mutants_without_probe={}",
        file_reports.len(),
        file_reports.iter().filter(|f| !f["parse_ok"].as_bool().unwrap()).count(),
        ids.probes.len(),
        ids.mutants.len(),
        without_probe.len()
    );
}
