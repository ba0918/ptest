//! 本体と php ワーカーの間の指示と返事。値の表し方は `wire` にある。

use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::wire::Value;

/// 本体からワーカーへの指示。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// 準備ファイルを読み込む(無ければ読み込まない)。返事は `Ready` か `LoadFailed`。
    Init {
        bootstrap: Option<PathBuf>,
        fail_on_warning: bool,
        /// 組が失敗したら、同じテスト関数の残りの組を始めずに `Done` を返すか(`--fail-fast`)。
        fail_fast: bool,
        /// テストの境界の循環参照の回収を省かないか。`#[Isolated]` のテスト用のプロセス(テスト関数1つで
        /// 終わるので、省いた回収を持ち越す先が無い)と、`ptest mutate` の起動し直す親(デストラクタを、
        /// ごみを残したテストの境界で動かす)。
        isolated: bool,
        /// `--coverage` の実行で、ptest の拡張が用意した通過記録の置き場の長さ。ワーカーは、置き場が無いか
        /// 長さが違えば `CoverageUnavailable` を返す。`--coverage` でなければ `None`。
        coverage: Option<u32>,
        /// `ptest mutate` の通過記録を取る実行の親か。テストごとの結果に、そのテストが実行した mutant の
        /// 演算子を入れる([`CaseResult::operators`])。
        operators: bool,
    },
    /// テストファイルを読み込む。返事は `Loaded` か `LoadFailed`。
    Load(PathBuf),
    /// テスト関数を実行する。返事は、組ごとの `Result`(`#[CasesFrom]` では先に `Cases`)と、最後の `Done`。
    Run(TestRequest),
    /// 省いた循環参照の回収が残っていれば、テストの外で行う。このワーカーに配るファイルがもう無いときに
    /// 送る。返事は、組の無い `Result` 1つで、その失敗と出力は、このワーカーの最後のテストの結果に足す。
    Collect,
    /// `ptest mutate` の親が読み込みの間に通った行の、通過記録を返す。返事は `LoadHits`。
    LoadHits,
    /// `ptest mutate` の親が開いているソケットの数を返す。返事は `Sockets`。
    Sockets,
    /// `ptest mutate` の親に、テストを実行する子を fork させる。子は、合言葉 `token` で本体に自分の接続を
    /// 開き、mutant `mutant`(0 なら無し)を有効にして `child` のテストを実行し、その接続に結果と `Done` を
    /// 返す。親の返事は `Forked` か `ForkFailed`。
    Fork {
        token: String,
        mutant: u64,
        child: ChildRequest,
    },
    /// fork した子を回収する(`Forked` の後に1回送る)。返事は `Reaped` か `WaitFailed`。
    Reap,
    /// 終了する。
    Quit,
}

/// `ptest mutate` の子に実行させるテスト。子は `requests` を順に実行し、テスト1件ごとに結果(有効な mutant の
/// 演算子が実行された回数を含む)を返す。失敗した結果か、作り直しを求める結果を返したら、残りを実行しない。
/// 省いた循環参照の回収が残っていれば、最後のテストの後に行い、その結果を `Collected` で返してから `Done` を
/// 返す。`isolated` なら、`#[Isolated]` のテスト関数だけの子で、テストの境界の回収を省かない。`record` なら、
/// 結果に、そのテストが実行した mutant の演算子を入れる(通過記録を取る実行の `#[Isolated]` のテスト)。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChildRequest {
    pub requests: Vec<TestRequest>,
    pub isolated: bool,
    pub record: bool,
}

/// 実行するテスト関数1つ。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestRequest {
    /// 名前空間込みの関数名。
    pub function: String,
    /// 掛かる `#[BeforeEach]` の関数(名前空間込み)。実行する順。
    pub before_each: Vec<String>,
    /// `#[Throws]` のクラス名。
    pub throws: Option<String>,
    pub cases: CasesRequest,
    /// PBT のテストなら、その試行の指示。組の無いテスト(`CasesRequest::None`)にだけ付ける。
    pub property: Option<PropertyRequest>,
}

/// PBT のテストの試行の指示。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PropertyRequest {
    /// そのテストの試行の入力を決める seed。
    pub seed: u64,
    /// 試行の数。
    pub runs: u64,
    /// 失敗した入力を縮小するか(`ptest mutate` では縮小しない)。
    pub shrink: bool,
    /// テスト1件の上限時間。ワーカーは、その 90% が過ぎたら新しい縮小の候補を始めない。
    pub timeout: std::time::Duration,
    /// 実行する試行の並びの長さ(`ptest mutate` の子と起動し直した親)。あれば、`assume` で捨てた試行も
    /// 成功として、ちょうどその数だけ実行する(失敗したらそこで終える)。
    pub executions: Option<u64>,
}

/// seed の表し方(16 桁の 16 進、小文字)。
pub fn seed_text(seed: u64) -> String {
    format!("{seed:016x}")
}

/// テスト関数の組の扱い。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CasesRequest {
    /// 組の無いテスト。
    None,
    /// `#[Cases]` のテスト。`labels` はソースから読んだ全ての組の `[キー]` の中身、`selected` は実行する組の位置。
    Listed {
        labels: Arc<[String]>,
        selected: Vec<usize>,
    },
    /// `#[CasesFrom]` のテスト。関数名は書かれたまま。
    From(String),
    /// 組の途中でワーカーが終わった `#[CasesFrom]` のテストの続き。関数をもう1回呼び、組の `[キー]` の
    /// 中身の並びが `labels` と同じなら `Cases` を返して、`remaining`(`labels` の中での位置)の組だけを
    /// 実行する。違うか、呼び出しが失敗したら、`remaining` の組をデータの準備の失敗にする。
    Again {
        function: String,
        labels: Vec<Vec<u8>>,
        remaining: Vec<usize>,
    },
    /// `ptest mutate` の子で、`#[CasesFrom]` の関数をもう1回呼び、組の `[キー]` の中身の並びが `labels` と
    /// 同じなら `Cases` を返して、組 `case`(`labels` の中での位置)だけを実行する。
    Pick {
        function: String,
        labels: Arc<[Vec<u8>]>,
        case: usize,
    },
}

fn path_value(path: &Path) -> Value {
    Value::str(path.as_os_str().as_encoded_bytes())
}

impl Command {
    pub fn to_value(&self) -> Value {
        match self {
            Command::Init {
                bootstrap,
                fail_on_warning,
                fail_fast,
                isolated,
                coverage,
                operators,
            } => Value::map(vec![
                ("type", Value::str("init")),
                (
                    "bootstrap",
                    bootstrap.as_deref().map_or(Value::Null, path_value),
                ),
                ("fail_on_warning", Value::Bool(*fail_on_warning)),
                ("fail_fast", Value::Bool(*fail_fast)),
                ("isolated", Value::Bool(*isolated)),
                (
                    "coverage",
                    coverage.map_or(Value::Null, |records| Value::Int(i64::from(records))),
                ),
                ("operators", Value::Bool(*operators)),
            ]),
            Command::Load(file) => Value::map(vec![
                ("type", Value::str("load")),
                ("file", path_value(file)),
            ]),
            Command::Run(request) => {
                let mut entries = vec![("type", Value::str("run"))];
                entries.extend(request_entries(request, None));
                Value::map(entries)
            }
            Command::Collect => Value::map(vec![("type", Value::str("collect"))]),
            Command::LoadHits => Value::map(vec![("type", Value::str("load_hits"))]),
            Command::Sockets => Value::map(vec![("type", Value::str("sockets"))]),
            Command::Fork {
                token,
                mutant,
                child,
            } => Value::map(vec![
                ("type", Value::str("fork")),
                ("token", Value::str(token)),
                (
                    "mutant",
                    Value::Int(i64::try_from(*mutant).unwrap_or(i64::MAX)),
                ),
                (
                    "tests",
                    Value::list(
                        child
                            .requests
                            .iter()
                            .enumerate()
                            .map(|(i, r)| {
                                Value::map(request_entries(r, child.requests[..i].last()))
                            })
                            .collect(),
                    ),
                ),
                ("isolated", Value::Bool(child.isolated)),
                ("record", Value::Bool(child.record)),
            ]),
            Command::Reap => Value::map(vec![("type", Value::str("reap"))]),
            Command::Quit => Value::map(vec![("type", Value::str("quit"))]),
        }
    }
}

/// テスト関数1つを表す項目(`run` の指示と、`fork` の指示の `tests` の要素)。
fn request_entries(
    request: &TestRequest,
    previous: Option<&TestRequest>,
) -> Vec<(&'static str, Value)> {
    let mut entries = vec![
        ("function", Value::str(&request.function)),
        (
            "before_each",
            Value::list(request.before_each.iter().map(Value::str).collect()),
        ),
        (
            "throws",
            request.throws.as_ref().map_or(Value::Null, Value::str),
        ),
        (
            "cases",
            cases_value(&request.cases, previous.map(|r| &r.cases)),
        ),
    ];
    if let Some(property) = &request.property {
        entries.push((
            "property",
            Value::map(vec![
                ("seed", Value::str(seed_text(property.seed))),
                (
                    "runs",
                    Value::Int(i64::try_from(property.runs).unwrap_or(i64::MAX)),
                ),
                ("shrink", Value::Bool(property.shrink)),
                (
                    "executions",
                    property.executions.map_or(Value::Null, |n| {
                        Value::Int(i64::try_from(n).unwrap_or(i64::MAX))
                    }),
                ),
                (
                    "timeout_ms",
                    Value::Int(i64::try_from(property.timeout.as_millis()).unwrap_or(i64::MAX)),
                ),
            ]),
        ));
    }
    entries
}

fn positions(items: &[usize]) -> Value {
    Value::list(
        items
            .iter()
            .map(|&i| Value::Int(i64::try_from(i).unwrap_or(i64::MAX)))
            .collect(),
    )
}

// 同じ組の一覧を使う指示が続く間は、子が直前の一覧を使い回す。
fn cases_value(cases: &CasesRequest, previous: Option<&CasesRequest>) -> Value {
    match cases {
        CasesRequest::None => Value::map(vec![("kind", Value::str("none"))]),
        CasesRequest::Listed { labels, selected } => Value::map(vec![
            ("kind", Value::str("listed")),
            (
                "labels",
                if matches!(previous, Some(CasesRequest::Listed {labels: prior, ..}) if Arc::ptr_eq(labels, prior))
                {
                    Value::Null
                } else {
                    Value::list(labels.iter().map(Value::str).collect())
                },
            ),
            ("selected", positions(selected)),
        ]),
        CasesRequest::From(function) => Value::map(vec![
            ("kind", Value::str("from")),
            ("function", Value::str(function)),
        ]),
        CasesRequest::Again {
            function,
            labels,
            remaining,
        } => Value::map(vec![
            ("kind", Value::str("again")),
            ("function", Value::str(function)),
            (
                "labels",
                Value::list(labels.iter().map(Value::str).collect()),
            ),
            ("remaining", positions(remaining)),
        ]),
        CasesRequest::Pick {
            function,
            labels,
            case,
        } => Value::map(vec![
            ("kind", Value::str("pick")),
            ("function", Value::str(function)),
            (
                "labels",
                if matches!(previous, Some(CasesRequest::Pick {labels: prior, ..}) if Arc::ptr_eq(labels, prior))
                {
                    Value::Null
                } else {
                    Value::list(labels.iter().map(Value::str).collect())
                },
            ),
            ("case", Value::Int(i64::try_from(*case).unwrap_or(i64::MAX))),
        ]),
    }
}

/// ワーカーから本体への返事。文字列は、ワーカーから届いたままのバイト列。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reply {
    /// 接続した直後に送る。`token` は本体が渡した合言葉。
    Hello { token: Vec<u8> },
    /// 準備ファイルを読み込んだ(または準備ファイルが無い)。
    Ready,
    /// テストファイルを読み込んだ。
    Loaded,
    /// 準備ファイルかテストファイルの読み込みで、例外か fatal error が起きた。`failure` は、その読み込みの
    /// 失敗(種別は `load`)。fatal error では `fatal` が true で、`failure` の場所は fatal error の場所。
    /// ワーカーはこの後に終わる。`failures` は、省いた循環参照の回収が残っている間の読み込みで、前の
    /// テストのデストラクタが起こしたかもしれない失敗(読み込みを止めた例外を含む)。空でなければ、本体は
    /// それをこのワーカーの前の結果に足し、新しいワーカーで読み込み直す。
    LoadFailed {
        failure: Failure,
        failures: Vec<Failure>,
        fatal: bool,
    },
    /// `#[CasesFrom]` の関数を呼んで分かった組の `[キー]` の中身。
    Cases { labels: Vec<Vec<u8>> },
    /// PBT のテストの試行を始める。`run` は何件目の試行か(1 から)、`outputs` は、前の返事の後にワーカーが
    /// 終わりの区切りまで書いたテストの出力の数(前の試行のもので、どれも結果に使わない)。
    Trial { run: u64, outputs: usize },
    /// PBT のテストの縮小で見つけた、今までで一番小さい反例(縮小を始める前は、失敗した試行のもの)。
    /// 出力は、本体がこの返事の直前に終わった区切りの対から読んで添える。
    Counterexample(CaseResult),
    /// テスト1件(組のあるテストでは組1つ)の結果。
    Result(CaseResult),
    /// `ptest mutate` の子で、最後のテストの後に、省いた循環参照の回収を行った結果。その失敗と
    /// 出力は、最後のテストの結果に足す。
    Collected(CaseResult),
    /// 指示されたテスト関数の全ての結果を返した。
    Done,
    /// 本体が渡した内容が、ワーカーが読み込んだものと合わない。
    Mismatch { message: Vec<u8> },
    /// テストの外の処理(`#[CasesFrom]` の関数)が、ワーカーで続けられない状態を残した。
    Unrecoverable { message: Vec<u8> },
    /// `ptest mutate` の子で、拡張が mutant の演算子を見つけられずに php を止めた。`message` は fatal error の説明。
    /// 子は、この後に何も返さずに終わる。
    SwitchFailed { message: Vec<u8> },
    /// deprecation か、失敗にしなかった warning と notice。
    Notice(Notice),
    /// `--coverage` の実行で、計装済みコードを実行できなくなった(計装済みコードを読めない、内容が違う、
    /// 通過記録の置き場が無い)。ワーカーは、この後にテストの結果を返さない。`message` はその説明。
    CoverageUnavailable { message: Vec<u8> },
    /// `ptest mutate` の親が、読み込みの間に通った行の通過記録のキーと、今開いているソケットの数(調べられ
    /// なければ `None`)。
    LoadHits {
        hits: Vec<u32>,
        sockets: Option<i64>,
    },
    /// `ptest mutate` の親が開いているソケットの数。調べられなければ `None`。
    Sockets { count: Option<i64> },
    /// `ptest mutate` の親が子を fork した。
    Forked { pid: i64 },
    /// fork できなかった。`errno` はその理由。
    ForkFailed { errno: i64 },
    /// 親が子を回収した。`exited` は終了コード、`signal` は止めたシグナル(どちらかだけがある)。
    Reaped {
        exited: Option<i64>,
        signal: Option<i64>,
    },
    /// 子を回収できなかった。
    WaitFailed { errno: i64 },
}

/// テスト1件の結果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaseResult {
    /// 組の位置(`#[Cases]` では本体が渡した全ての組の中での位置、`#[CasesFrom]` では `Cases` の中での
    /// 位置)。組の無いテストと、組が分かる前に失敗した `#[CasesFrom]` のテストでは `None`。
    pub case: Option<usize>,
    /// 失敗の内容。起きた順。空なら成功。
    pub failures: Vec<Failure>,
    /// 前準備の始めから片付けの終わりまでの時間(ナノ秒)。
    pub duration_ns: u64,
    /// テストの標準出力。失敗したときだけ。ワーカーは送らず、本体がワーカーの標準出力から読む。
    pub output: Vec<u8>,
    /// ワーカーが、テストの境界で ptest の仕組みを元どおりにできず、作り直しが要る。ワーカーはこの結果の
    /// 後に何も実行せず、終了の指示を待つ。
    pub restart: bool,
    /// エラーハンドラを元どおりにできなかった理由。テストの失敗にはしないが、作り直したことと一緒に
    /// 標準エラー出力に出す。
    pub handler: Option<Vec<u8>>,
    /// この結果の後も、ワーカーが、テストの後の循環参照の回収を省いたまま、まだ回収していないか。
    pub deferred: bool,
    /// `--coverage` の実行で、テスト1件の間に通った行の、通過記録のキー。
    pub hits: Vec<u32>,
    /// `ptest mutate` の通過記録を取る実行の親で、テスト1件の間に実行した mutant の演算子の番号(届いた順)。
    /// 記録していない結果では `None`。
    pub operators: Option<Vec<u64>>,
    /// `ptest mutate` の子で、テスト1件の間に、有効な mutant の演算子が実行された回数。
    /// 数えていない結果では `None`。
    pub executed: Option<u64>,
    /// PBT のテストの結果で、前の返事の後にワーカーが終わりの区切りまで書いたテストの出力の数。最後のものが
    /// この結果の出力になる。PBT のテストでなければ `None`(出力は1つ)。
    pub outputs: Option<usize>,
    /// PBT のテストが使った seed。PBT のテストでなければ `None`。
    pub seed: Option<u64>,
    /// PBT のテストが試行の失敗で失敗したときの、失敗した試行と最小反例。
    pub counterexample: Option<Box<Counterexample>>,
    /// ワーカーが止まったので、通過記録が届かなかった(PBT のテストの縮小の候補の途中で止まり、それまでで
    /// 一番小さい反例で報告する結果)。ワーカーは送らない。
    pub unrecorded: bool,
    /// PBT のテストが行った試行の並びの長さ(`assume` で捨てた試行を含む実行の数)。
    pub executions: Option<u64>,
}

/// PBT のテストの、失敗した試行と最小反例。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Counterexample {
    /// 失敗した試行が何件目か(1 から)。
    pub runs: u64,
    /// 縮小で入力を小さくできた回数。
    pub shrinks: u64,
    /// 最小反例で取った値。取った順。最小反例を持たない失敗(異常終了、タイムアウト、作り直し)では空。
    pub values: Vec<Drawn>,
}

/// 最小反例で取った値1つ。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Drawn {
    pub label: Option<Vec<u8>>,
    /// 値を取る関数を呼んだ場所。
    pub place: Option<Place>,
    /// 値を `expected` と同じ作り方で文字列にしたもの。
    pub value: Vec<u8>,
}

impl Counterexample {
    /// 最小反例を持たない失敗(`runs` 件目の試行の途中で、ワーカーが止まったか作り直しを求めた)。
    pub fn without_values(runs: u64) -> Counterexample {
        Counterexample {
            runs,
            shrinks: 0,
            values: Vec::new(),
        }
    }
}

/// seed の文字列(16 桁の 16 進)を読む。
pub fn parse_seed(text: &[u8]) -> Option<u64> {
    if text.len() != 16 || !text.iter().all(u8::is_ascii_hexdigit) {
        return None;
    }
    u64::from_str_radix(std::str::from_utf8(text).ok()?, 16).ok()
}

/// 失敗の種別。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FailureKind {
    Assertion,
    Exception,
    NoAssertion,
    Warning,
    Setup,
    Cleanup,
    Data,
    /// テストファイルの読み込みに失敗した。
    Load,
    /// 上限時間を超えた。本体だけが作る。
    Timeout,
    /// ワーカーが結果を返さずに終わった。本体だけが作る。
    Crash,
    /// テストが、ptest の仕組みを元どおりにできない状態を残した。
    Harness,
}

impl FailureKind {
    /// JSONL の `kind` に出す値。
    pub fn as_str(self) -> &'static str {
        match self {
            FailureKind::Assertion => "assertion",
            FailureKind::Exception => "exception",
            FailureKind::NoAssertion => "no_assertion",
            FailureKind::Warning => "warning",
            FailureKind::Setup => "setup",
            FailureKind::Cleanup => "cleanup",
            FailureKind::Data => "data",
            FailureKind::Load => "load",
            FailureKind::Timeout => "timeout",
            FailureKind::Crash => "crash",
            FailureKind::Harness => "harness",
        }
    }

    /// ワーカーが送ってよい種別。`crash` は本体だけが作る。
    fn parse(text: &[u8]) -> Option<FailureKind> {
        [
            FailureKind::Assertion,
            FailureKind::Exception,
            FailureKind::NoAssertion,
            FailureKind::Warning,
            FailureKind::Setup,
            FailureKind::Cleanup,
            FailureKind::Data,
            FailureKind::Load,
            FailureKind::Harness,
        ]
        .into_iter()
        .find(|kind| kind.as_str().as_bytes() == text)
    }
}

/// ファイルの中の場所。`file` は php が報告した絶対パス。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    pub file: Vec<u8>,
    pub line: u32,
}

/// 呼び出しの履歴の要素1つ。実行していた場所と、その場所を含む関数。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub place: Place,
    pub function: Vec<u8>,
}

/// 失敗の内容1つ。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    pub kind: FailureKind,
    pub message: Vec<u8>,
    pub place: Option<Place>,
    pub expected: Option<Vec<u8>>,
    pub actual: Option<Vec<u8>>,
    /// `assert_eq` の失敗の、値の違い。あるときは `expected` と `actual` が無い。
    pub differences: Option<Box<Differences>>,
    pub trace: Option<Vec<Frame>>,
}

/// `assert_eq` の失敗の、値の違い。違う場所の一覧と、text 形式の差分の元になる行。`T` は文字列の表し方。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Differences<T = Vec<u8>> {
    /// 見つけた違い。最初の 50 件まで。
    pub entries: Vec<Difference<T>>,
    /// 違いを探すのを途中でやめ、比べていない所が残ったか。
    pub stopped: bool,
    /// 期待した値の、違いのある枝だけを 1 要素 1 行に整形した行。
    pub expected_lines: Vec<T>,
    /// 同じく、実際の値の行。
    pub actual_lines: Vec<T>,
}

/// 違い1つ。片方の値にしか無いときは、無い側が `None`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Difference<T = Vec<u8>> {
    /// 配列とオブジェクトの中の場所(`['meta']['age']`、`->total`)。一番外側の値は空。一番外側の複数行の
    /// 文字列の行の違いでは `None`。
    pub path: Option<T>,
    /// 複数行の文字列の、違う行の行番号(1 から)。
    pub line: Option<u64>,
    pub expected: Option<T>,
    pub actual: Option<T>,
}

impl<T> Differences<T> {
    /// 文字列の表し方を `text` で変えたもの。
    pub fn map<U>(&self, text: impl Fn(&T) -> U) -> Differences<U> {
        Differences {
            entries: self
                .entries
                .iter()
                .map(|entry| Difference {
                    path: entry.path.as_ref().map(&text),
                    line: entry.line,
                    expected: entry.expected.as_ref().map(&text),
                    actual: entry.actual.as_ref().map(&text),
                })
                .collect(),
            stopped: self.stopped,
            expected_lines: self.expected_lines.iter().map(&text).collect(),
            actual_lines: self.actual_lines.iter().map(&text).collect(),
        }
    }
}

/// テストの外の warning と notice か、deprecation か。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeKind {
    Deprecation,
    Warning,
}

/// deprecation か、失敗にしなかった warning と notice 1件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub kind: NoticeKind,
    pub message: Vec<u8>,
    pub place: Option<Place>,
    /// テストの中(前準備、本体、片付け)で出たか。
    pub in_test: bool,
}

/// 読めない返事だった。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProtocolError {
    pub reason: String,
}

fn invalid(reason: &str) -> ProtocolError {
    ProtocolError {
        reason: reason.to_owned(),
    }
}

fn bytes(value: &Value, key: &str) -> Result<Vec<u8>, ProtocolError> {
    value
        .get(key)
        .and_then(Value::as_bytes)
        .map(<[u8]>::to_vec)
        .ok_or_else(|| invalid(key))
}

fn optional_bytes(value: &Value, key: &str) -> Result<Option<Vec<u8>>, ProtocolError> {
    match value.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Str(text)) => Ok(Some(text.clone())),
        Some(Value::Bool(_) | Value::Int(_) | Value::Array(_)) => Err(invalid(key)),
    }
}

fn line(value: &Value, key: &str) -> Result<u32, ProtocolError> {
    value
        .get(key)
        .and_then(Value::as_int)
        .and_then(|n| u32::try_from(n).ok())
        .ok_or_else(|| invalid(key))
}

/// `file` と `line` があれば、場所にする。行の無い場所(内部の関数など)は場所なしとする。
fn place(value: &Value) -> Result<Option<Place>, ProtocolError> {
    let Some(file) = optional_bytes(value, "file")? else {
        return Ok(None);
    };
    let line = line(value, "line")?;
    if file.is_empty() || line == 0 {
        return Ok(None);
    }
    Ok(Some(Place { file, line }))
}

fn failure(value: &Value) -> Result<Failure, ProtocolError> {
    let kind = FailureKind::parse(&bytes(value, "kind")?).ok_or_else(|| invalid("kind"))?;
    let trace = match value.get("trace") {
        None | Some(Value::Null) => None,
        Some(frames) => Some(
            frames
                .items()
                .ok_or_else(|| invalid("trace"))?
                .map(|frame| {
                    Ok(Frame {
                        place: Place {
                            file: bytes(frame, "file")?,
                            line: line(frame, "line")?,
                        },
                        function: bytes(frame, "function")?,
                    })
                })
                .collect::<Result<Vec<_>, ProtocolError>>()?,
        ),
    };
    Ok(Failure {
        kind,
        message: bytes(value, "message")?,
        place: place(value)?,
        expected: optional_bytes(value, "expected")?,
        actual: optional_bytes(value, "actual")?,
        differences: differences(value)?,
        trace,
    })
}

/// 文字列の並び。
fn texts(value: &Value, key: &str) -> Result<Vec<Vec<u8>>, ProtocolError> {
    value
        .get(key)
        .and_then(Value::items)
        .ok_or_else(|| invalid(key))?
        .map(|item| {
            item.as_bytes()
                .map(<[u8]>::to_vec)
                .ok_or_else(|| invalid(key))
        })
        .collect()
}

/// 失敗の内容の `differences`、`differences_stopped`、`diff`。`differences` が無ければ `None`。
fn differences(value: &Value) -> Result<Option<Box<Differences>>, ProtocolError> {
    let Some(entries) = value.get("differences") else {
        return Ok(None);
    };
    let entries = entries
        .items()
        .ok_or_else(|| invalid("differences"))?
        .map(|entry| {
            let line = match entry.get("line") {
                None => None,
                Some(line) => Some(
                    line.as_int()
                        .and_then(|n| u64::try_from(n).ok())
                        .ok_or_else(|| invalid("differences"))?,
                ),
            };
            Ok(Difference {
                path: optional_bytes(entry, "path")?,
                line,
                expected: optional_bytes(entry, "expected")?,
                actual: optional_bytes(entry, "actual")?,
            })
        })
        .collect::<Result<Vec<_>, ProtocolError>>()?;
    let stopped = match value.get("differences_stopped") {
        None => false,
        Some(stopped) => stopped
            .as_bool()
            .ok_or_else(|| invalid("differences_stopped"))?,
    };
    let diff = value.get("diff").ok_or_else(|| invalid("diff"))?;
    Ok(Some(Box::new(Differences {
        entries,
        stopped,
        expected_lines: texts(diff, "expected")?,
        actual_lines: texts(diff, "actual")?,
    })))
}

/// 通過記録のキー(1つ4バイト、リトルエンディアン)。無ければ空。
fn hits(value: &Value) -> Result<Vec<u32>, ProtocolError> {
    match value.get("hits") {
        None => Ok(Vec::new()),
        Some(Value::Str(packed)) if packed.len() % 4 == 0 => Ok(packed
            .as_chunks::<4>()
            .0
            .iter()
            .map(|key| u32::from_le_bytes(*key))
            .collect()),
        Some(_) => Err(invalid("hits")),
    }
}

fn int(value: &Value, key: &str) -> Result<i64, ProtocolError> {
    value
        .get(key)
        .and_then(Value::as_int)
        .ok_or_else(|| invalid(key))
}

fn optional_int(value: &Value, key: &str) -> Result<Option<i64>, ProtocolError> {
    match value.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Int(n)) => Ok(Some(*n)),
        Some(_) => Err(invalid(key)),
    }
}

/// テスト1件の結果(`result` と `collected` の返事)。
fn case_result(value: &Value) -> Result<CaseResult, ProtocolError> {
    let case = match value.get("case") {
        None | Some(Value::Null) => None,
        Some(index) => Some(
            index
                .as_int()
                .and_then(|n| usize::try_from(n).ok())
                .ok_or_else(|| invalid("case"))?,
        ),
    };
    let failures = value
        .get("failures")
        .and_then(Value::items)
        .ok_or_else(|| invalid("failures"))?
        .map(failure)
        .collect::<Result<_, _>>()?;
    let duration_ns = value
        .get("duration_ns")
        .and_then(Value::as_int)
        .and_then(|n| u64::try_from(n).ok())
        .ok_or_else(|| invalid("duration_ns"))?;
    // 出力は、ワーカーの標準出力から読んで、受け取った側が添える
    Ok(CaseResult {
        case,
        failures,
        duration_ns,
        output: Vec::new(),
        restart: value
            .get("restart")
            .and_then(Value::as_bool)
            .ok_or_else(|| invalid("restart"))?,
        handler: optional_bytes(value, "handler")?,
        deferred: match value.get("deferred") {
            None => false,
            Some(deferred) => deferred.as_bool().ok_or_else(|| invalid("deferred"))?,
        },
        hits: hits(value)?,
        operators: match value.get("operators") {
            None => None,
            Some(numbers) => Some(
                numbers
                    .items()
                    .ok_or_else(|| invalid("operators"))?
                    .map(|n| {
                        n.as_int()
                            .and_then(|n| u64::try_from(n).ok())
                            .ok_or_else(|| invalid("operators"))
                    })
                    .collect::<Result<_, _>>()?,
            ),
        },
        executed: match value.get("executed") {
            None => None,
            Some(count) => Some(
                count
                    .as_int()
                    .and_then(|n| u64::try_from(n).ok())
                    .ok_or_else(|| invalid("executed"))?,
            ),
        },
        outputs: match value.get("outputs") {
            None => None,
            Some(count) => Some(count_of(count).ok_or_else(|| invalid("outputs"))?),
        },
        seed: match value.get("seed") {
            None => None,
            Some(seed) => Some(
                seed.as_bytes()
                    .and_then(parse_seed)
                    .ok_or_else(|| invalid("seed"))?,
            ),
        },
        counterexample: match value.get("property") {
            None => None,
            Some(property) => Some(Box::new(counterexample(property)?)),
        },
        unrecorded: false,
        executions: match value.get("executions") {
            None => None,
            Some(count) => Some(
                count
                    .as_int()
                    .and_then(|n| u64::try_from(n).ok())
                    .ok_or_else(|| invalid("executions"))?,
            ),
        },
    })
}

fn counterexample(value: &Value) -> Result<Counterexample, ProtocolError> {
    let count = |key: &str| {
        value
            .get(key)
            .and_then(Value::as_int)
            .and_then(|n| u64::try_from(n).ok())
            .ok_or_else(|| invalid(key))
    };
    Ok(Counterexample {
        runs: count("runs")?,
        shrinks: count("shrinks")?,
        values: value
            .get("counterexample")
            .and_then(Value::items)
            .ok_or_else(|| invalid("counterexample"))?
            .map(|drawn| {
                Ok(Drawn {
                    label: optional_bytes(drawn, "label")?,
                    place: place(drawn)?,
                    value: bytes(drawn, "value")?,
                })
            })
            .collect::<Result<_, _>>()?,
    })
}

fn count_of(value: &Value) -> Option<usize> {
    value.as_int().and_then(|n| usize::try_from(n).ok())
}

impl Reply {
    pub fn from_value(value: &Value) -> Result<Reply, ProtocolError> {
        let kind = bytes(value, "type")?;
        match kind.as_slice() {
            b"hello" => Ok(Reply::Hello {
                token: bytes(value, "token")?,
            }),
            b"ready" => Ok(Reply::Ready),
            b"loaded" => Ok(Reply::Loaded),
            b"load_failed" => Ok(Reply::LoadFailed {
                failure: failure(value.get("failure").ok_or_else(|| invalid("failure"))?)?,
                fatal: match value.get("fatal") {
                    None => false,
                    Some(fatal) => fatal.as_bool().ok_or_else(|| invalid("fatal"))?,
                },
                failures: match value.get("failures") {
                    None => Vec::new(),
                    Some(failures) => failures
                        .items()
                        .ok_or_else(|| invalid("failures"))?
                        .map(failure)
                        .collect::<Result<_, _>>()?,
                },
            }),
            b"cases" => Ok(Reply::Cases {
                labels: value
                    .get("labels")
                    .and_then(Value::items)
                    .ok_or_else(|| invalid("labels"))?
                    .map(|label| match label {
                        Value::Str(text) => Ok(text.clone()),
                        Value::Int(n) => Ok(n.to_string().into_bytes()),
                        Value::Null | Value::Bool(_) | Value::Array(_) => Err(invalid("labels")),
                    })
                    .collect::<Result<_, _>>()?,
            }),
            b"trial" => Ok(Reply::Trial {
                run: value
                    .get("run")
                    .and_then(Value::as_int)
                    .and_then(|n| u64::try_from(n).ok())
                    .ok_or_else(|| invalid("run"))?,
                outputs: value
                    .get("outputs")
                    .and_then(count_of)
                    .ok_or_else(|| invalid("outputs"))?,
            }),
            b"result" => Ok(Reply::Result(case_result(value)?)),
            b"counterexample" => {
                // 反例は失敗した試行のものなので、失敗の無いものは受け取らない(作り直しで、テストが成功に
                // ならないように)
                let result = case_result(value)?;
                if result.failures.is_empty() {
                    return Err(invalid("failures"));
                }
                Ok(Reply::Counterexample(result))
            }
            b"collected" => Ok(Reply::Collected(case_result(value)?)),
            b"done" => Ok(Reply::Done),
            b"load_hits" => Ok(Reply::LoadHits {
                hits: hits(value)?,
                sockets: optional_int(value, "sockets")?,
            }),
            b"sockets" => Ok(Reply::Sockets {
                count: optional_int(value, "count")?,
            }),
            b"forked" => Ok(Reply::Forked {
                pid: int(value, "pid")?,
            }),
            b"fork_failed" => Ok(Reply::ForkFailed {
                errno: int(value, "errno")?,
            }),
            b"wait_failed" => Ok(Reply::WaitFailed {
                errno: int(value, "errno")?,
            }),
            b"reaped" => Ok(Reply::Reaped {
                exited: optional_int(value, "exited")?,
                signal: optional_int(value, "signal")?,
            }),
            b"mismatch" => Ok(Reply::Mismatch {
                message: bytes(value, "message")?,
            }),
            b"unrecoverable" => Ok(Reply::Unrecoverable {
                message: bytes(value, "message")?,
            }),
            b"switch_failed" => Ok(Reply::SwitchFailed {
                message: bytes(value, "message")?,
            }),
            b"coverage_unavailable" => Ok(Reply::CoverageUnavailable {
                message: bytes(value, "message")?,
            }),
            b"notice" => {
                let kind = match bytes(value, "kind")?.as_slice() {
                    b"deprecation" => NoticeKind::Deprecation,
                    b"warning" => NoticeKind::Warning,
                    _ => return Err(invalid("kind")),
                };
                Ok(Reply::Notice(Notice {
                    kind,
                    message: bytes(value, "message")?,
                    place: place(value)?,
                    in_test: value
                        .get("in_test")
                        .and_then(Value::as_bool)
                        .ok_or_else(|| invalid("in_test"))?,
                }))
            }
            _ => Err(invalid("type")),
        }
    }
}

/// ワーカーが、標準出力のパイプを今読むよう本体に頼むメッセージ(`read_stdout`)か。返事ではない。
/// ワーカーは、本体が読まないまま一定の量を書くたびに、書いた後に送る(パイプの容量を超えて書いて
/// 止まらないように)。本体は、待たずに読めるだけ読み、元の返事を待ち続ける。
pub(crate) fn asks_to_read_stdout(value: &Value) -> bool {
    value.get("type").and_then(Value::as_bytes) == Some(b"read_stdout".as_slice())
}

/// 配列のキーの並び(テストで使う)。
#[cfg(test)]
fn keys(value: &Value) -> Vec<crate::wire::Key> {
    match value {
        Value::Array(entries) => entries.iter().map(|(k, _)| k.clone()).collect(),
        Value::Null | Value::Bool(_) | Value::Int(_) | Value::Str(_) => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::Key;

    #[test]
    fn doubling_the_cases_in_a_fork_command_does_not_quadruple_its_size() {
        let size = |count: usize| {
            let labels = (0..count).map(|i| format!("row-{i:04}")).collect();
            let mut request = TestRequest {
                function: "check".to_owned(),
                before_each: vec![],
                throws: None,
                cases: CasesRequest::Listed {
                    labels,
                    selected: vec![],
                },
                property: None,
            };
            let requests = (0..count)
                .map(|i| {
                    if let CasesRequest::Listed { selected, .. } = &mut request.cases {
                        *selected = vec![i];
                    }
                    request.clone()
                })
                .collect();
            Command::Fork {
                token: "token".to_owned(),
                mutant: 1,
                child: ChildRequest {
                    requests,
                    isolated: false,
                    record: false,
                },
            }
            .to_value()
            .encode()
            .len()
        };
        let small = size(64);
        let large = size(128);
        assert!(large < 3 * small, "{small} -> {large}");
    }

    #[test]
    fn request_to_read_the_output_is_told_apart_from_the_replies() {
        let request = Value::map(vec![("type", Value::str("read_stdout"))]);
        let reply = Value::map(vec![("type", Value::str("done"))]);

        assert!(asks_to_read_stdout(&request));
        assert!(!asks_to_read_stdout(&reply));
    }

    #[test]
    fn run_command_carries_the_cases_to_run() {
        let command = Command::Run(TestRequest {
            function: "Tests\\t".to_owned(),
            before_each: vec!["Tests\\setup".to_owned()],
            throws: None,
            cases: CasesRequest::Listed {
                labels: ["0".to_owned(), "bulk".to_owned()].into(),
                selected: vec![1],
            },
            property: None,
        });

        let value = command.to_value();

        assert_eq!(value.get("function"), Some(&Value::str("Tests\\t")));
        let cases = value.get("cases").unwrap();
        assert_eq!(cases.get("kind"), Some(&Value::str("listed")));
        assert_eq!(
            keys(cases.get("labels").unwrap()),
            vec![Key::Int(0), Key::Int(1)]
        );
        assert_eq!(
            cases
                .get("selected")
                .unwrap()
                .items()
                .unwrap()
                .collect::<Vec<_>>(),
            vec![&Value::Int(1)]
        );
    }

    #[test]
    fn result_reply_is_read_with_its_failures() {
        let value = Value::map(vec![
            ("type", Value::str("result")),
            ("case", Value::Int(2)),
            (
                "failures",
                Value::list(vec![Value::map(vec![
                    ("kind", Value::str("assertion")),
                    ("message", Value::str(b"m\xE9")),
                    ("file", Value::str("/p/t.php")),
                    ("line", Value::Int(3)),
                    ("expected", Value::str("1")),
                    (
                        "trace",
                        Value::list(vec![Value::map(vec![
                            ("file", Value::str("/p/t.php")),
                            ("line", Value::Int(3)),
                            ("function", Value::str("t")),
                        ])]),
                    ),
                ])]),
            ),
            ("duration_ns", Value::Int(1500)),
            ("restart", Value::Bool(false)),
        ]);

        let Reply::Result(result) = Reply::from_value(&value).unwrap() else {
            panic!();
        };

        assert_eq!(result.case, Some(2));
        let failure = &result.failures[0];
        assert_eq!(failure.kind, FailureKind::Assertion);
        assert_eq!(failure.message, b"m\xE9");
        assert_eq!(failure.place.as_ref().unwrap().line, 3);
        assert_eq!(failure.expected.as_deref(), Some(&b"1"[..]));
        assert_eq!(failure.actual, None);
        assert_eq!(failure.trace.as_ref().unwrap()[0].function, b"t");
    }

    #[test]
    fn crash_is_not_a_kind_that_a_worker_can_send() {
        let value = Value::map(vec![
            ("type", Value::str("result")),
            ("case", Value::Null),
            (
                "failures",
                Value::list(vec![Value::map(vec![
                    ("kind", Value::str("crash")),
                    ("message", Value::str("m")),
                ])]),
            ),
            ("duration_ns", Value::Int(1)),
        ]);

        assert!(Reply::from_value(&value).is_err());
        assert_eq!(FailureKind::Crash.as_str(), "crash");
    }

    #[test]
    fn run_command_to_continue_cases_from_carries_the_labels_and_the_remaining_cases() {
        let command = Command::Run(TestRequest {
            function: "Tests\\t".to_owned(),
            before_each: Vec::new(),
            throws: None,
            cases: CasesRequest::Again {
                function: "provider".to_owned(),
                labels: vec![b"a".to_vec(), b"b\xE9".to_vec()],
                remaining: vec![1],
            },
            property: None,
        });

        let value = command.to_value();

        let cases = value.get("cases").unwrap();
        assert_eq!(cases.get("kind"), Some(&Value::str("again")));
        assert_eq!(cases.get("function"), Some(&Value::str("provider")));
        assert_eq!(
            cases
                .get("labels")
                .unwrap()
                .items()
                .unwrap()
                .collect::<Vec<_>>(),
            vec![&Value::str("a"), &Value::str(b"b\xE9")]
        );
        assert_eq!(
            cases
                .get("remaining")
                .unwrap()
                .items()
                .unwrap()
                .collect::<Vec<_>>(),
            vec![&Value::Int(1)]
        );
    }

    fn result_value(failures: Vec<Value>, extra: Vec<(&str, Value)>) -> Value {
        let mut entries = vec![
            ("type", Value::str("result")),
            ("case", Value::Null),
            ("failures", Value::list(failures)),
            ("duration_ns", Value::Int(1)),
        ];
        entries.extend(extra);
        Value::map(entries)
    }

    #[test]
    fn harness_failure_without_a_place_and_the_request_to_start_again_are_read_from_a_result() {
        let value = result_value(
            vec![Value::map(vec![
                ("kind", Value::str("harness")),
                ("message", Value::str("m")),
            ])],
            vec![
                ("restart", Value::Bool(true)),
                ("handler", Value::str("理由")),
            ],
        );

        let Reply::Result(result) = Reply::from_value(&value).unwrap() else {
            panic!();
        };

        assert_eq!(result.failures[0].kind, FailureKind::Harness);
        assert_eq!(FailureKind::Harness.as_str(), "harness");
        assert_eq!(result.failures[0].place, None);
        assert!(result.restart);
        assert_eq!(result.handler.as_deref(), Some("理由".as_bytes()));
    }

    #[test]
    fn result_without_the_request_to_start_again_keeps_the_worker() {
        let value = result_value(Vec::new(), vec![("restart", Value::Bool(false))]);

        let Reply::Result(result) = Reply::from_value(&value).unwrap() else {
            panic!();
        };

        assert!(!result.restart);
        assert_eq!(result.handler, None);
    }

    #[test]
    fn result_tells_whether_the_worker_has_skipped_collections_it_has_not_made_up_for() {
        let skipping = result_value(
            Vec::new(),
            vec![
                ("restart", Value::Bool(false)),
                ("deferred", Value::Bool(true)),
            ],
        );
        let normal = result_value(Vec::new(), vec![("restart", Value::Bool(false))]);

        let (Reply::Result(skipping), Reply::Result(normal)) = (
            Reply::from_value(&skipping).unwrap(),
            Reply::from_value(&normal).unwrap(),
        ) else {
            panic!();
        };

        assert!(skipping.deferred);
        assert!(!normal.deferred);
    }

    #[test]
    fn load_failure_may_carry_failures_of_destructors_of_earlier_tests() {
        let load = || {
            (
                "failure",
                Value::map(vec![
                    ("kind", Value::str("load")),
                    ("message", Value::str("m")),
                ]),
            )
        };
        let plain = Value::map(vec![("type", Value::str("load_failed")), load()]);
        let carrying = Value::map(vec![
            ("type", Value::str("load_failed")),
            load(),
            (
                "failures",
                Value::list(vec![Value::map(vec![
                    ("kind", Value::str("cleanup")),
                    ("message", Value::str("d")),
                ])]),
            ),
        ]);

        let (Reply::LoadFailed { failures: none, .. }, Reply::LoadFailed { failures: some, .. }) = (
            Reply::from_value(&plain).unwrap(),
            Reply::from_value(&carrying).unwrap(),
        ) else {
            panic!();
        };

        assert!(none.is_empty());
        assert_eq!(some.len(), 1);
        assert_eq!(some[0].kind, FailureKind::Cleanup);
    }

    #[test]
    fn load_failure_carries_its_failure_and_whether_it_was_a_fatal_error() {
        let value = Value::map(vec![
            ("type", Value::str("load_failed")),
            (
                "failure",
                Value::map(vec![
                    ("kind", Value::str("load")),
                    ("message", Value::str("Fatal error: m")),
                    ("file", Value::str("/p/t.php")),
                    ("line", Value::Int(6)),
                ]),
            ),
            ("fatal", Value::Bool(true)),
        ]);

        let Reply::LoadFailed { failure, fatal, .. } = Reply::from_value(&value).unwrap() else {
            panic!();
        };

        assert_eq!(failure.kind, FailureKind::Load);
        assert_eq!(FailureKind::Load.as_str(), "load");
        assert_eq!(failure.place.map(|p| p.line), Some(6));
        assert!(fatal);
    }

    #[test]
    fn hits_of_a_result_are_keys_of_four_bytes_each() {
        let mut packed = Vec::new();
        for key in [1u32, 300, 70_000, u32::MAX] {
            packed.extend_from_slice(&key.to_le_bytes());
        }
        let with = result_value(
            Vec::new(),
            vec![
                ("restart", Value::Bool(false)),
                ("hits", Value::str(&packed)),
            ],
        );
        let without = result_value(Vec::new(), vec![("restart", Value::Bool(false))]);
        let broken = result_value(
            Vec::new(),
            vec![
                ("restart", Value::Bool(false)),
                ("hits", Value::str([1, 2, 3])),
            ],
        );

        let (Reply::Result(with), Reply::Result(without)) = (
            Reply::from_value(&with).unwrap(),
            Reply::from_value(&without).unwrap(),
        ) else {
            panic!();
        };

        assert_eq!(with.hits, vec![1, 300, 70_000, u32::MAX]);
        assert!(without.hits.is_empty());
        assert!(Reply::from_value(&broken).is_err());
    }

    #[test]
    fn operators_of_a_result_are_read_when_recorded() {
        let with = result_value(
            Vec::new(),
            vec![
                ("restart", Value::Bool(false)),
                ("operators", Value::list(vec![Value::Int(3), Value::Int(1)])),
            ],
        );
        let without = result_value(Vec::new(), vec![("restart", Value::Bool(false))]);
        let empty = result_value(
            Vec::new(),
            vec![
                ("restart", Value::Bool(false)),
                ("operators", Value::list(Vec::new())),
            ],
        );

        let (Reply::Result(with), Reply::Result(without), Reply::Result(empty)) = (
            Reply::from_value(&with).unwrap(),
            Reply::from_value(&without).unwrap(),
            Reply::from_value(&empty).unwrap(),
        ) else {
            panic!();
        };

        assert_eq!(with.operators, Some(vec![3, 1]));
        assert_eq!(without.operators, None);
        assert_eq!(empty.operators, Some(Vec::new()));
    }

    #[test]
    fn unknown_reply_type_is_an_error() {
        let value = Value::map(vec![("type", Value::str("bogus"))]);

        assert!(Reply::from_value(&value).is_err());
    }
}
