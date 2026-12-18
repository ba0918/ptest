use ptest_core::discovery::collect::collect;
use ptest_core::instrument::{KeySpace, line_count, with_instrumenter};
use ptest_core::php_version::SyntaxVersion::Php85;
use ptest_runner::wire::Value;
use std::hint::black_box;
use std::time::Instant;

fn measure(mut task: impl FnMut()) {
    task();
    let start = Instant::now();
    const REPEATS: u32 = 20;
    for _ in 0..REPEATS {
        task();
    }
    println!(
        "{}",
        start.elapsed().as_secs_f64() * 1000.0 / f64::from(REPEATS)
    );
}

fn main() {
    let args: Vec<_> = std::env::args().collect();
    let size: usize = args[2].parse().expect("size");
    if args[1] == "rust-wire" {
        let value = Value::list((0..size).map(|i| Value::str(format!("row{i}"))).collect());
        assert_eq!(Value::decode(&value.encode()), Ok(value.clone()));
        return measure(|| {
            black_box(Value::decode(&value.encode()).expect("decode"));
        });
    }
    let mut source = String::from("<?php\nnamespace Bench;\n");
    for i in 0..size {
        source.push_str(&format!("use function Lib\\a{i} as alias{i};\n"));
    }
    for i in 0..size {
        source.push_str(&format!(
            "function f{i}($x) {{ if ($x) return alias{i}(); }}\n"
        ));
    }
    match args[1].as_str() {
        "rust-parse" => measure(|| {
            assert_eq!(
                collect(&source, Php85).expect("parse").functions.len(),
                size
            );
        }),
        "rust-instrument" => {
            let bytes = source.as_bytes();
            let keys = KeySpace::new().reserve(line_count(bytes)).expect("keys");
            with_instrumenter(|worker| {
                measure(|| {
                    black_box(worker.instrument(bytes, Php85, &keys).expect("instrument"));
                });
            })
            .expect("worker");
        }
        _ => panic!("unknown workload"),
    }
}
