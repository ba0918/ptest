//! `ptest dashboard` が画面を作るために、プロジェクトのファイルを1つずつ調べる。全てのファイルを調べるときも、変わった
//! ファイルだけを調べ直すときも、同じ関数を使う。PHP は実行しない。
//!
//! エラーは [`crate::plan_report`] と同じにする。テストのディレクトリのファイルをまとめて見る検査は、ファイルごとの
//! 結果([`Tested::doubtful`] と [`Examined::names`])から誤りがあり得ると分かったときだけ、[`check_tests`] で行う。

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, Read};
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::SystemTime;

use crate::ReportTest;
use crate::check::{self, Selection, content_problem, walk_problem};
use crate::config::Config;
use crate::coverage::{Fingerprint, KnownTest, Outside, on_threads, short_tag_as_cause};
use crate::discovery::collect::{Facts, Placement, SyntaxCause, collect};
use crate::discovery::files::{SourceFile, display_path, php_files, resolve, top};
use crate::discovery::sources::SourceTree;
use crate::discovery::{
    DiscoveredFile, Discovery, FileContent, discover, not_utf8, parser_thread_problem,
};
use crate::instrument::{
    Examined as Parsed, InstrumentError, Instrumenter, KeySpace, Outline, Outlined, Wanted,
    line_count, parsable,
};
use crate::mutation::Mutations;
use crate::php_version::SyntaxVersion;
use crate::problem::Problem;
use crate::unchanged::{Look, Paths};
use crate::xxh64::xxh64;

/// 調べるファイル1つと、その役割。
pub struct Place {
    pub file: SourceFile,
    /// テストのディレクトリにある。
    pub tests: bool,
    /// テストファイルでなければ、計装の対象になる。
    source: bool,
    /// 宣言した名前を、テストのディレクトリの名前と比べる `sources` のファイル。
    named: bool,
    /// 別のパスで、テストのディレクトリにもある。
    twin: bool,
}

impl Place {
    /// 中身を使うか。
    pub fn used(&self) -> bool {
        self.tests || self.source || self.named
    }
}

/// 探し始めるディレクトリ1つ。
struct Top {
    dir: PathBuf,
    real: PathBuf,
    tests: bool,
    sources: bool,
}

/// 調べるファイルの範囲。設定と、`sources_exclude` に当たるものが変わらない間、使える。
pub struct Scope {
    /// 渡されたままのルート。
    given: PathBuf,
    /// ルート([`resolve`] したもの)。
    root: PathBuf,
    config: Arc<Config>,
    tops: Vec<Top>,
    outside: Outside,
    matched: HashSet<PathBuf>,
}

/// [`Scope::all`] の結果。
pub struct All {
    /// パスのバイト列の昇順。
    pub places: Vec<Place>,
    /// 見つけたが、`places` に無いパス(除外したファイル、計装の対象でないファイル、同じ実体の2つ目からのパス)。
    pub others: Vec<PathBuf>,
    /// `sources` の読めないディレクトリの問題。
    pub problems: Vec<Problem>,
    /// テストのディレクトリに、読めないディレクトリがあるか。
    pub unread_tests: bool,
    /// `sources_exclude` に当たるものの、実体のパス。
    pub excluded: Paths,
}

impl Scope {
    pub fn new(root: &Path, config: Arc<Config>) -> Scope {
        let resolved = resolve(root);
        let mut tops: Vec<Top> = Vec::new();
        let tests = config.tests.iter().map(|dir| (dir, true));
        for (dir, is_tests) in tests.chain(config.sources.iter().map(|dir| (dir, false))) {
            let dir = top(&resolved, dir);
            let at = tops.iter().position(|top| top.dir == dir);
            let at = at.unwrap_or_else(|| {
                let real = fs::canonicalize(&dir).unwrap_or_default();
                tops.push(Top {
                    dir,
                    real,
                    tests: false,
                    sources: false,
                });
                tops.len() - 1
            });
            tops[at].tests |= is_tests;
            tops[at].sources |= !is_tests;
        }
        Scope {
            given: root.to_path_buf(),
            outside: Outside::new(root, config.bootstrap.as_deref()),
            root: resolved,
            config,
            tops,
            matched: HashSet::new(),
        }
    }

    /// ファイル1つの役割が、そのファイルのパスだけで決まるか。リンクを通して重なっているディレクトリがあると、同じ
    /// ファイルに2つのパスから届くので、決まらない。
    pub fn is_plain(&self) -> bool {
        self.tops.iter().enumerate().all(|(at, a)| {
            a.real != Path::new("")
                && self.tops[..at].iter().all(|b| {
                    let below = |a: &Top, b: &Top| {
                        a.dir.strip_prefix(&b.dir).ok() == a.real.strip_prefix(&b.real).ok()
                    };
                    below(a, b) && below(b, a)
                })
        })
    }

    /// 今ある全てのファイル。
    pub fn all(&mut self) -> All {
        let (tests, unread) = php_files(&self.given, &self.config.tests);
        let tree = SourceTree::find(&self.given, self.config.source_dirs());
        let problems = tree
            .walk_errors
            .iter()
            .filter(|error| !self.outside.dir(&self.given.join(&error.path)))
            .map(walk_problem)
            .collect();
        let reals: HashMap<PathBuf, usize> = tests
            .iter()
            .enumerate()
            .map(|(at, file)| (file.real.clone(), at))
            .collect();
        let mut others: Vec<PathBuf> = (tests.iter().chain(&tree.files))
            .flat_map(|file| file.aliases.iter().cloned())
            .collect();
        for file in tree.excluded {
            others.push(file.absolute);
            others.extend(file.aliases);
        }
        let mut places: Vec<Place> = tests.into_iter().map(in_tests).collect();
        for file in tree.files {
            let source = !self.outside.file(&file);
            match reals.get(&file.real) {
                Some(&at) if places[at].file.absolute == file.absolute => {
                    places[at].source = source;
                }
                twin => {
                    let place = Place {
                        tests: false,
                        source,
                        named: twin.is_none() && !self.outside.below(&file),
                        twin: twin.is_some(),
                        file,
                    };
                    places.push(place);
                }
            }
        }
        let unused = places.extract_if(.., |place| !place.used());
        others.extend(unused.map(|place| place.file.absolute));
        places.sort_by(|a, b| bytes(&a.file.path).cmp(bytes(&b.file.path)));
        let excluded = tree.matched.iter().collect();
        self.matched = tree.matched;
        All {
            places,
            others,
            problems,
            unread_tests: !unread.is_empty(),
            excluded,
        }
    }

    /// 後から見つけた通常のファイル `absolute`。[`Scope::is_plain`] のときに使う。パスが UTF-8 として正しくなければ
    /// `None`。
    pub fn place(&self, absolute: PathBuf) -> Option<Place> {
        let below = |top: &&Top| absolute.starts_with(&top.dir);
        let top = self.tops.iter().find(below)?;
        let inside = absolute.strip_prefix(&top.dir).ok()?;
        inside.to_str()?;
        let file = SourceFile {
            path: display_path(&self.root, &absolute),
            real: top.real.join(inside),
            unreadable: None,
            utf8_path: true,
            aliases: Vec::new(),
            links: Vec::new(),
            absolute,
        };
        let holds = |wanted: fn(&Top) -> bool| {
            let mut tops = self.tops.iter().filter(|top| wanted(top));
            tops.any(|top| file.absolute.starts_with(&top.dir))
        };
        let tests = holds(|top| top.tests);
        let source = holds(|top| top.sources) && !self.matched.contains(&file.real);
        Some(Place {
            tests,
            source: source && !self.outside.file(&file),
            named: source && !tests && !self.outside.below(&file),
            twin: false,
            file,
        })
    }
}

fn in_tests(file: SourceFile) -> Place {
    Place {
        file,
        tests: true,
        source: false,
        named: false,
        twin: false,
    }
}

fn bytes(path: &Path) -> &[u8] {
    path.as_os_str().as_encoded_bytes()
}

/// ファイル1つを調べた結果。
pub struct Examined {
    /// 読んだときの状態。
    pub look: Look,
    /// 読んだ内容。読めなければ `None`。
    pub original: Option<Fingerprint>,
    /// テストのディレクトリの名前と重なるかを見る、宣言した名前([`name_hash`])。昇順で重複なし。
    pub names: Vec<u64>,
    /// テストのディレクトリにあるファイルの分。
    pub test: Option<Tested>,
    pub source: Sourced,
}

/// テストのディレクトリのファイル1つ。
pub struct Tested {
    pub tests: Vec<ReportTest>,
    /// `#[Test]` の付いた関数を含むか。
    pub is_test_file: bool,
    /// 解析できたか。
    pub parsed: bool,
    /// このファイルを含めた検査([`check_tests`])が誤りになり得るか。
    pub doubtful: bool,
}

/// `sources` のファイルとして。
pub enum Sourced {
    /// 計装の対象にならない。
    Unused,
    /// 短い開始タグ `<?` があるので計装しない。
    ShortTag,
    Failed(Problem),
    Target {
        outline: Outline,
        size: Size,
    },
}

/// 通過記録のキーの数。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Size {
    lines: u64,
    probes: u64,
}

/// 調べるときに、どのファイルでも同じもの。
#[derive(Clone, Copy)]
pub struct Survey<'s> {
    pub root: &'s Path,
    pub config: &'s Config,
    pub syntax: SyntaxVersion,
    pub threads: NonZeroUsize,
    /// 調べ終えたファイルの数を足す所。
    pub done: Option<&'s AtomicUsize>,
}

impl Survey<'_> {
    /// `places` を調べて、`keep` した結果を同じ順に返す。`mutants` が真のファイルには、mutant と関数の一覧も渡す。
    /// 読むのと解析は、スレッドで分け合う。解析の結果は大きいので、全てを同時に持たないように、スレッドの中で `keep`
    /// に渡す。
    pub fn examine<R: Send>(
        &self,
        places: &[&Place],
        mutants: impl Fn(&Place) -> bool + Sync,
        keep: impl Fn(&Place, Examined, Option<Mutations>) -> R + Sync,
    ) -> Result<Vec<R>, Problem> {
        on_threads(self.threads, places.len(), |instrumenter, index| {
            let place = places[index];
            let (examined, found) = self.one(instrumenter, place, mutants(place));
            let kept = keep(place, examined, found);
            if let Some(done) = self.done {
                done.fetch_add(1, Ordering::Relaxed);
            }
            kept
        })
        .map_err(|error| parser_thread_problem(&error))
    }

    fn one(
        &self,
        instrumenter: &Instrumenter,
        place: &Place,
        mutants: bool,
    ) -> (Examined, Option<Mutations>) {
        let file = &place.file;
        let read = if !file.utf8_path {
            (Look::at(&file.absolute), Err(FileContent::PathNotUtf8))
        } else if let Some(reason) = &file.unreadable {
            let content = FileContent::Unreadable(reason.clone());
            (Look::at(&file.absolute), Err(content))
        } else {
            let (look, read) = read(&file.absolute);
            (
                look,
                read.map_err(|error| FileContent::Unreadable(error.to_string())),
            )
        };
        let mut examined = Examined {
            look: read.0,
            original: None,
            names: Vec::new(),
            test: None,
            source: Sourced::Unused,
        };
        let source = match read.1 {
            Ok(source) => source,
            Err(content) => {
                if place.source {
                    examined.source = failed(file, content.clone());
                }
                examined.test = place.tests.then(|| self.tested(file, content));
                return (examined, None);
            }
        };
        examined.original = Some(Fingerprint::of(&source));
        let not_utf8 = (place.tests || place.twin)
            .then(|| not_utf8(&source))
            .flatten();
        // 開始タグが無ければ、ファイル全体が PHP のコードの外の文字で、実行可能な行が無い
        let coded = place.source && source.windows(2).any(|pair| pair == b"<?");
        let wanted = Wanted {
            facts: (place.tests || place.twin || place.named) && not_utf8.is_none(),
            outline: coded,
        };
        let Parsed { facts, outlined } = if wanted.facts || wanted.outline {
            let conditions = self.config.mutate_conditions;
            instrumenter.examine(&source, self.syntax, conditions, wanted)
        } else {
            Parsed {
                facts: None,
                outlined: None,
            }
        };
        // 別のパスでテストのディレクトリにもあるファイルの名前は、そちらで数える
        if let Some(Ok(facts)) = &facts
            && (place.tests || place.named)
        {
            examined.names = names(facts);
        }
        let mut is_test_file = false;
        if place.tests || place.twin {
            let content = match (not_utf8, facts) {
                (Some(content), _) => content,
                (None, Some(Err(error))) => FileContent::Syntax(error),
                (None, Some(Ok(facts))) => FileContent::Parsed(facts),
                (None, None) => unreachable!("テストのディレクトリのファイルは、必ず解析する"),
            };
            let tested = self.tested(file, content);
            is_test_file = tested.is_test_file;
            examined.test = place.tests.then_some(tested);
        }
        let Some(outlined) = outlined.filter(|_| !is_test_file) else {
            return (examined, None);
        };
        let (sourced, found) = match outlined {
            // 計装の対象から外したファイル
            Ok(outlined) if outlined.excluded => (Sourced::Unused, None),
            Ok(Outlined {
                outline,
                probes,
                found,
                ..
            }) => {
                let size = Size {
                    lines: line_count(&source),
                    probes,
                };
                let mutations = mutants
                    .then(|| crate::mutation::build(&source, &file.path.to_string_lossy(), &found));
                (Sourced::Target { outline, size }, mutations)
            }
            Err(error) => match short_tag_as_cause(InstrumentError::Syntax(error), &source) {
                InstrumentError::Syntax(error) if error.cause == SyntaxCause::ShortOpenTag => {
                    (Sourced::ShortTag, None)
                }
                InstrumentError::Syntax(error) => (failed(file, FileContent::Syntax(error)), None),
                InstrumentError::Thread(_) | InstrumentError::KeyRange { .. } => {
                    unreachable!("構文の誤りは、構文の誤りのまま")
                }
            },
        };
        examined.source = sourced;
        (examined, found)
    }

    fn tested(&self, file: &SourceFile, content: FileContent) -> Tested {
        let lookalikes = match &content {
            FileContent::Parsed(facts) => !facts.lookalikes.is_empty(),
            _ => true,
        };
        let parsed = matches!(content, FileContent::Parsed(_));
        let discovered = DiscoveredFile {
            file: file.clone(),
            content,
        };
        let is_test_file = discovered.is_test_file();
        let tests = discovered
            .tests()
            .into_iter()
            .map(|test| ReportTest {
                skipped: test.skip_reason.is_some(),
                known: KnownTest::from_test(test),
            })
            .collect();
        let alone = Discovery {
            files: vec![discovered],
            walk_errors: Vec::new(),
            source_files: Vec::new(),
        };
        Tested {
            tests,
            is_test_file,
            parsed,
            doubtful: lookalikes || self.check(&alone).is_err(),
        }
    }

    fn check(&self, discovery: &Discovery) -> Result<(), Vec<Problem>> {
        let selection = Selection {
            paths: &[],
            filter: None,
        };
        check::check_for_run(self.root, &self.config.tests, discovery, &selection).map(|_| ())
    }

    /// テストのディレクトリの全てのファイルと、それと同じ名前を宣言しているかもしれない `sources` のファイル
    /// `sources` を読み直して、[`crate::plan_report`] と同じ検査をする。
    pub fn check_tests(&self, sources: Vec<SourceFile>) -> Result<(), Vec<Problem>> {
        let mut discovery = discover(self.root, &self.config.tests, self.syntax)
            .map_err(|problem| vec![problem])?;
        let parsed = on_threads(self.threads, sources.len(), |_, index| {
            let source = fs::read(&sources[index].absolute).ok()?;
            collect(&parsable(&source), self.syntax).ok()
        })
        .map_err(|error| vec![parser_thread_problem(&error)])?;
        discovery.source_files = sources
            .into_iter()
            .zip(parsed)
            .filter_map(|(file, facts)| {
                let content = FileContent::Parsed(facts?);
                Some(DiscoveredFile { file, content })
            })
            .collect();
        self.check(&discovery)
    }
}

/// 全ての計装の対象(パスのバイト列の昇順)の通過記録のキーが足りるか。足りないファイルごとの問題を返す。
pub fn too_many_lines<'f>(files: impl Iterator<Item = (&'f str, Size)>) -> Vec<Problem> {
    let mut space = KeySpace::new();
    files
        .filter(|(_, size)| space.reserve_with(size.lines, size.probes).is_err())
        .map(|(path, _)| crate::coverage::too_many_lines(Path::new(path)))
        .collect()
}

/// 実行前のエラーを出す順に並べて、同じものを1つにする。
pub fn sorted(mut problems: Vec<Problem>) -> Vec<Problem> {
    check::sort_problems(&mut problems);
    problems.dedup();
    problems
}

fn failed(file: &SourceFile, content: FileContent) -> Sourced {
    let file = file.clone();
    content_problem(&DiscoveredFile { file, content }).map_or(Sourced::Unused, Sourced::Failed)
}

/// `path` を読む。開いたファイルの状態を見るので、パスの指すものが途中で替わっても、読んだものの状態になる。
fn read(path: &Path) -> (Look, io::Result<Vec<u8>>) {
    let read = File::open(path).and_then(|mut file| {
        let looked = SystemTime::now();
        let metadata = file.metadata()?;
        let mut bytes = Vec::with_capacity(usize::try_from(metadata.len()).unwrap_or(0));
        file.read_to_end(&mut bytes)?;
        Ok((Look::of(Some(&metadata), looked), bytes))
    });
    match read {
        Ok((look, bytes)) => (look, Ok(bytes)),
        Err(error) => (Look::at(path), Err(error)),
    }
}

/// `facts` の、読み込むと宣言される関数とクラスの名前。
fn names(facts: &Facts) -> Vec<u64> {
    let declared = |placement: Placement| placement != Placement::InFunctionBody;
    let functions = (facts.functions.iter())
        .filter(|function| declared(function.placement))
        .map(|function| name_hash('f', &function.qualified_name));
    let classes = (facts.class_likes.iter())
        .filter(|class| declared(class.placement))
        .map(|class| name_hash('c', &class.qualified_name));
    let mut names: Vec<u64> = functions.chain(classes).collect();
    names.sort_unstable();
    names.dedup();
    names
}

/// 種類 `kind` の名前 `name` のハッシュ。php は大文字と小文字を区別しない。
fn name_hash(kind: char, name: &str) -> u64 {
    xxh64(format!("{kind}{}", name.to_ascii_lowercase()).as_bytes())
}
