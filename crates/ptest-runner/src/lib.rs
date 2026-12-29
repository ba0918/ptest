//! ptest の本体のうち、php ワーカーを起動してテストを実行する部分。
#![deny(clippy::print_stdout, clippy::print_stderr)]

mod atomic_file;
pub mod browser;
pub mod coverage;
pub mod diagnostics;
pub mod failed;
mod failure;
pub mod fuzz;
pub mod judged;
pub mod library;
pub mod mutate;
mod paths;
pub mod pool;
pub mod property;
pub mod protocol;
mod request;
pub mod run;
mod saving;
pub mod seeds;
pub mod share;
pub mod stdout;
pub mod store;
pub mod watching;
pub mod wire;
pub mod worker;
