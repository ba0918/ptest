//! 本体と php ワーカーの間の指示と返事。値の表し方は `wire` にある。

mod decode;
mod encode;
#[cfg(test)]
mod tests;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

pub use crate::property::{parse_seed, seed_text};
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
        /// 別のプロセスのための設定。
        processes: std::sync::Arc<crate::share::ProcessSettings>,
    },
    /// テストファイルを読み込む。返事は `Loaded` か `LoadFailed`。
    Load(PathBuf),
    /// テスト関数を実行する。返事は、組ごとの `Result`(`#[CasesFrom]` では先に `Cases`)と、最後の `Done`。
    Run(TestRequest),
    Fuzz(TestRequest),
    Input {
        remaining: std::time::Duration,
        choices: Option<Vec<i64>>,
    },
    /// 省いた循環参照の回収が残っていれば、テストの外で行う。このワーカーに配るファイルがもう無いときに
    /// 送る。返事は、組の無い `Result` 1つで、その失敗と出力は、このワーカーの最後のテストの結果に足す。
    Collect,
    /// `ptest mutate` の親が読み込みの間に通った行の、通過記録を返す。返事は `LoadHits`。
    LoadHits,
    /// 計装した `ptest run` で、テストの外(準備ファイルかテストファイルの読み込み)で通った行の通過記録を
    /// 返す。返事は `LoadHits`(ソケットの数は調べない。調べるとリソースの番号が進み、テストから見える)。
    OutsideHits,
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
    /// `requests` のそれぞれの上限時間(秒に切り上げ、1 以上)。子は、テストが別のプロセスに渡す値に入れる。
    pub limits: Vec<u64>,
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
    /// 計装した実行では、関数を呼ぶ間に通った行の通過記録のキーも付く。
    Cases {
        labels: Vec<Vec<u8>>,
        hits: Vec<u32>,
    },
    /// PBT のテストの試行を始める。`run` は何件目の試行か(1 から)、`outputs` は、前の返事の後にワーカーが
    /// 終わりの区切りまで書いたテストの出力の数(前の試行のもので、どれも結果に使わない)。
    Trial { run: u64, outputs: usize },
    /// 前の試行の選択と通過記録を渡し、次の入力を求める。初回は選択なし。
    NextInput {
        choices: Option<Vec<i64>>,
        hits: Vec<u32>,
        discarded: bool,
    },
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
    /// 計装する実行で、テスト(か試行)の間かテストの外で、別のプロセスの記録が今回の計装と食い違ったか、
    /// テストの間に発行した ID の記録が返ってこなかった。ワーカーは、この後に結果を返さない。
    Process(ProcessProblem),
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
    pub browser: Option<Box<serde_json::Value>>,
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
    pub handler: Option<Box<[u8]>>,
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
    /// `ptest mutate` の通過記録を取る実行で、プロセス1つのサーバーが mutant の演算子を実行したときの、そのこと。
    /// 無ければ `None`。
    pub processes: Option<Box<SentValues>>,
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
    /// `--coverage` の実行で、ワーカーがこのテストに付けた番号(0 はテストの外)。
    pub epoch: u64,
    /// `--coverage` の実行で、前に結果を送ったテストの実行中に始まり、後で決まった分岐の側:
    /// (そのテストの番号, 分岐の記録のキー)。
    pub late: Vec<(u64, u32)>,
}

/// PBT のテストの、失敗した試行と最小反例。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Counterexample {
    pub choices: Option<Vec<i64>>,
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
            choices: None,
            runs,
            shrinks: 0,
            values: Vec::new(),
        }
    }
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

/// 失敗にした例外の原因(`getPrevious()`)1つ。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Previous {
    pub message: Vec<u8>,
    pub place: Option<Place>,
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
    /// 例外の原因。近い順。
    pub previous: Vec<Previous>,
    /// 原因が `previous` の後ろにもあるか。
    pub previous_stopped: bool,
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

/// ワーカーが、標準出力のパイプを今読むよう本体に頼むメッセージ(`read_stdout`)か。返事ではない。
/// ワーカーは、本体が読まないまま一定の量を書くたびに、書いた後に送る(パイプの容量を超えて書いて
/// 止まらないように)。本体は、待たずに読めるだけ読み、元の返事を待ち続ける。
pub(crate) fn asks_to_read_stdout(value: &Value) -> bool {
    value.get("type").and_then(Value::as_bytes) == Some(b"read_stdout".as_slice())
}

/// ワーカーが、終わったテストか試行の、別のプロセスの記録を待つことを知らせるメッセージ。返事ではない。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RecordWait {
    /// 待ち始めた(`record_wait`)。
    Started,
    /// 待ち終えた(`record_waited`)。値は、ワーカーが測った待った時間。
    Ended(Duration),
}

impl RecordWait {
    pub fn from_value(value: &Value) -> Option<RecordWait> {
        match value.get("type").and_then(Value::as_bytes) {
            Some(b"record_wait") => Some(RecordWait::Started),
            Some(b"record_waited") => {
                let nanos = value.get("ns").and_then(Value::as_int).unwrap_or_default();
                Some(RecordWait::Ended(Duration::from_nanos(
                    u64::try_from(nanos).unwrap_or_default(),
                )))
            }
            _ => None,
        }
    }
}

/// 別のプロセスの記録の問題。食い違いと返ってこないことが両方あれば、食い違いだけを知らせる。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProcessProblem {
    /// 今回の計装と違う計装で書かれた記録の、`[[containers]]` の名前(同じマシンなら `_local`)。
    Mismatch(Vec<String>),
    /// 返ってこなかった記録。
    Missing(Box<MissingRecords>),
    /// `ptest mutate` の通過記録を取る実行で、対象の mutant の演算子を実行した、プロセス1つのサーバー。
    Single {
        /// サーバーの種類と名前。
        servers: Vec<(ServerKind, String)>,
        /// テストファイルごとに進める実行で、mutant を実行せずに止めるテストファイル(出力に使う形のパス)。
        /// 全ての通過記録を取ってから止めるときは `None`。
        file: Option<String>,
    },
}

/// 返ってこなかった記録。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MissingRecords {
    /// 拡張の目印が無く、原因の分からない値を渡した先。`php_args()` の名前(引数なしなら `_local`)か、
    /// `process_headers()` なら空文字列。
    pub targets: Vec<String>,
    /// 拡張が、書き込みに失敗した目印を置いた、`.ptest/share/` の下の名前。
    pub unwritten: Vec<String>,
    /// `[[containers]]` の全ての名前。`process_headers()` のリクエストを受け得たサーバーとして示す(ヘッダーからは、
    /// どのサーバーに送ったか分からない)。
    pub servers: Vec<String>,
    /// mutant を有効にした子のテストに、記録が返ってこなかったことのほかには、失敗が無かったか。
    pub passed: bool,
}

/// `ptest mutate` の通過記録を取る実行で、テストが値を渡した別のプロセスのうち、プロセス1つのサーバーが mutant の
/// 演算子を実行したこと。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SentValues {
    pub single: Vec<SingleServer>,
}

/// リクエストを受けたときに、プロセスが1つだけのサーバー。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SingleServer {
    pub kind: ServerKind,
    /// `[[containers]]` の名前。
    pub name: String,
    /// そこで実行した mutant の演算子の番号。
    pub operators: Vec<u64>,
}

/// 常駐のサーバーの種類。プロセスを増やす方法が違う。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ServerKind {
    /// `php -S`(SAPI は `cli-server`)。
    BuiltIn,
    /// php-fpm(SAPI は `fpm-fcgi`)。
    Fpm,
}
