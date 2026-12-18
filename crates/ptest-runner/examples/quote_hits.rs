//! Livewire の PoC で、見積もりを計算した直後に、そのテストの通過行を関数ごとに取り出す。

use std::path::Path;

use ptest_runner::store;
use serde_json::json;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let root = Path::new(".");
    let test = Path::new("tests/Quote.php");
    let version = store::version_of(root, test, "quote").ok_or("missing quote version")?;
    let hits = store::read_all(root)
        .into_iter()
        .find(|coverage| coverage.test_file == test)
        .and_then(|mut coverage| coverage.tests.remove("quote"))
        .ok_or("missing quote coverage")?;
    let mut functions = Vec::new();
    for (path, entry) in version.sources {
        for function in entry.functions {
            let range = function.first..=function.last;
            let lines: Vec<_> = hits
                .iter()
                .filter(|hit| hit.file == path && range.contains(&hit.line))
                .map(|hit| hit.line)
                .collect();
            if !lines.is_empty() {
                functions.push(json!({
                    "file": path.file_name().and_then(|s| s.to_str()).ok_or("invalid filename")?,
                    "name": function.name, "lines": lines,
                    "first": function.first, "last": function.last
                }));
            }
        }
    }
    println!("{}", serde_json::to_string(&functions)?);
    Ok(())
}
