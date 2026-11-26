//! ptest の本体のうち、PHP を実行せずにできる部分: 設定の読み込み、テストの発見、実行前のエラーの判定。
#![deny(clippy::print_stdout, clippy::print_stderr)]

pub mod check;
pub mod config;
pub mod discovery;
pub mod php_version;
pub mod problem;
