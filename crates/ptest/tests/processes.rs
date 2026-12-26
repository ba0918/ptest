//! テストが `\Ptest\php_args()` か `\Ptest\process_headers()` の値を付けた別のプロセス(同じマシンの子
//! プロセス、パスの違う場所で動く1回だけの CLI、`php -S` のサーバー)で通った行が、そのテストの記録に
//! 入ること、記録が食い違うか返ってこなければ止まること、`.ptest/share/` の用意と片付けとロックを確かめる。
//!
//! Docker は使わない。サーバーは、検査のコードが同じマシンの `php -S` を起動する。
//! 子プロセスに拡張を付けるため、拡張は設定の `extension` で本体に読み込ませる(`php_args()` が同じ
//! 読み込みの指定を返す)。

#[path = "processes_cases/child.rs"]
mod child;
#[path = "processes_cases/config.rs"]
mod config;
#[path = "processes_cases/containers.rs"]
mod containers;
#[path = "processes_cases/fpm.rs"]
mod fpm_cases;
#[path = "processes_cases/fuzz.rs"]
mod fuzz;
#[path = "processes_cases/idle.rs"]
mod idle;
#[path = "processes_cases/inflight.rs"]
mod inflight;
#[path = "processes_cases/problems.rs"]
mod problems;
#[path = "processes_cases/record_wait.rs"]
mod record_wait;
#[path = "processes_cases/reload.rs"]
mod reload;
#[path = "processes_cases/server.rs"]
mod server_cases;
#[path = "processes_cases/share.rs"]
mod share;
#[path = "processes_cases/warnings.rs"]
mod warnings;

#[path = "support/execution.rs"]
#[expect(dead_code, reason = "fixture はサーバーの起動の検査で使う")]
mod execution;
#[path = "support/fpm.rs"]
mod fpm;
#[path = "processes_cases/project.rs"]
mod project;
#[path = "support/records.rs"]
mod records;
#[path = "support/server.rs"]
#[expect(dead_code, reason = "pid は mutate の検査で使う")]
mod server;
mod support;
