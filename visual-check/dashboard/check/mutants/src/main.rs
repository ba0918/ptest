//! Stores mutation results for a project without judging: `<root> <wanted.json> <unix seconds>`.
//! Which mutants a file has, their IDs and the function hashes are the real ones; only the statuses are given.

use std::error::Error;
use std::path::Path;

use ptest_core::instrument::with_instrumenter;
use ptest_core::php_version::SyntaxVersion;
use ptest_core::xxh64::{hex, xxh64};
use ptest_runner::judged::{self, FunctionKey, JudgedFunction, JudgedMutant};
use serde_json::Value;

const TESTS: [&str; 7] = ["0", "1", "23", "4", "41", "60", "9"];

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [root, wanted, saved_at] = &args[..] else {
        return Err("usage: <root> <wanted.json> <unix seconds>".into());
    };
    let root = Path::new(root);
    let wanted: Vec<Value> = serde_json::from_slice(&std::fs::read(wanted)?)?;
    let functions = with_instrumenter(|instrumenter| {
        let mut all = Vec::new();
        for file in &wanted {
            let path = file["file"].as_str().expect("a path");
            let source = std::fs::read(root.join(path)).expect("a source file");
            let found = instrumenter
                .mutations(&source, SyntaxVersion::LATEST, path, true)
                .expect("a source file that parses");
            let ordinals = found.ordinals();
            let mut functions: Vec<JudgedFunction<'_>> = found
                .functions
                .iter()
                .zip(ordinals)
                .map(|(function, ordinal)| JudgedFunction {
                    key: FunctionKey {
                        file: path.to_owned(),
                        name: function.name.clone(),
                        ordinal,
                    },
                    hash: function.hash.clone(),
                    conditions: true,
                    mutants: Vec::new(),
                })
                .collect();
            let given = |status: &str, tests: u64, unexecuted: bool| (status.to_owned(), tests, unexecuted);
            let mut listed = file["mutants"].as_array().cloned();
            let mut survived = file["survived"].as_u64().unwrap_or(0);
            let mut no_tests = file["no_tests"].as_u64().unwrap_or(0);
            for mutant in &found.mutants {
                let replaced = (mutant.original.as_str(), mutant.replacement.as_str());
                let (status, tests, unexecuted) = if let Some(listed) = &mut listed {
                    let Some(at) = listed.iter().position(|m| {
                        (m["original"].as_str(), m["replacement"].as_str())
                            == (Some(replaced.0), Some(replaced.1))
                    }) else {
                        continue;
                    };
                    let m = listed.remove(at);
                    given(
                        m["status"].as_str().expect("a status"),
                        m["tests"].as_u64().expect("a count"),
                        m["unexecuted"].as_bool().expect("a flag"),
                    )
                } else if survived > 0 {
                    survived -= 1;
                    given("survived", 1, false)
                } else if no_tests > 0 {
                    no_tests -= 1;
                    given("no_tests", 0, false)
                } else {
                    break;
                };
                functions[mutant.unit].mutants.push(JudgedMutant {
                    id: mutant.id.clone().into(),
                    status: status.into(),
                    line: mutant.line,
                    original: mutant.original.clone().into(),
                    replacement: mutant.replacement.clone().into(),
                    tests: TESTS
                        .iter()
                        .take(tests as usize)
                        .map(|n| format!("Tests\\Http\\Area0\\area0_with_{n}"))
                        .collect::<Vec<_>>()
                        .into(),
                    tests_total: tests as usize,
                    also_in_load: false,
                    unexecuted,
                    tests_not_reaching: Vec::new().into(),
                    tests_not_reaching_total: 0,
                });
            }
            assert!(
                survived + no_tests == 0 && listed.is_none_or(|l| l.is_empty()),
                "{path}: not enough mutants"
            );
            all.extend(functions);
        }
        all
    })?;
    judged::save(root, functions, true, |_, _| true).map_err(|problem| problem.message)?;
    for entry in std::fs::read_dir(judged::dir(root))? {
        let path = entry?.path();
        let text = std::fs::read_to_string(&path)?;
        let (_, body) = text.split_once('\n').ok_or("no hash line")?;
        let mut run: Value = serde_json::from_str(body)?;
        run["saved_at"] = (saved_at.parse::<u64>()? * 1_000_000_000).into();
        let body = serde_json::to_string(&run)?;
        std::fs::write(&path, format!("{}\n{body}", hex(xxh64(body.as_bytes()))))?;
    }
    Ok(())
}
