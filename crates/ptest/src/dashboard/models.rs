//! 今の [`Model`] を持ち続けるもの。リクエストのたびに、元のファイルが変わったかを確かめて、変わったものの分だけを作り
//! 直す。

use std::collections::{HashMap, HashSet};
use std::fs;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock, RwLockReadGuard};
use std::time::{Duration, Instant};

use ptest_core::affected::version::stored_path;
use ptest_core::config::{self, CONFIG_FILE, Config, DEFAULT_BOOTSTRAP, Purpose};
use ptest_core::coverage::Fingerprint;
use ptest_core::discovery::files::{SourceFile, resolve};
use ptest_core::mutation::{Mutations, over_mutations};
use ptest_core::parallel;
use ptest_core::php_version;
use ptest_core::problem::{Problem, ProblemKind, path_text};
use ptest_core::survey::{self, Examined, Place, Scope, Sourced, Survey};
use ptest_core::unchanged::Look;
use ptest_core::xxh64::xxh64;
use ptest_runner::judged::Saved;
use ptest_runner::store;

use super::coverage::{Counted, Counts, Coverage};
use super::model::{Entries, Entry, Model, MutantCounts, Source, Target, count, shown};
use super::stamp::{self, Known, Results, Seen, SeenFile, State, Tree, Watched};
use crate::cpu_count;
use crate::report::no_coverage;

/// 今の [`Model`]。
pub struct Models {
    shared: Arc<Shared>,
    worker: Worker,
}

struct Shared {
    root: PathBuf,
    content: RwLock<Content>,
    /// 確かめている間と作っている間、ロックする。
    refreshing: Mutex<Refreshing>,
    returning: Arc<Mutex<Returning>>,
}

/// メモリを返させるスレッド([`return_memory`])の様子。
#[derive(Default)]
enum Returning {
    #[default]
    Idle,
    Waiting,
    /// 待っている間に、また使い終わったメモリがある。
    Again,
}

impl Returning {
    fn lock(returning: &Mutex<Returning>) -> MutexGuard<'_, Returning> {
        returning.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// 作ったもの。
enum Content {
    /// まだ作っていないか、作っている途中で失敗した。
    Nothing,
    /// 調べる前にエラーになった。次に必ず作り直す。
    Failed(Vec<Problem>),
    Made(Box<Made>),
}

#[derive(Default)]
struct Refreshing {
    /// 最後に作ったものが今の内容だと、最後に確かめ始めた時刻。
    checked: Option<Instant>,
    /// 手放した [`Made`] の、`php -l` で確かめた結果。
    compiled: Option<Compiled>,
}

/// `php -l` で確かめた結果。
struct Compiled {
    php: Interpreter,
    /// [`Entry::file`] ごとの、確かめた内容と、コンパイルできるか。
    files: HashMap<u64, (Fingerprint, bool)>,
}

/// 確かめるのに使った php。
struct Interpreter {
    command: String,
    version: String,
    /// コマンドのファイル。
    file: SeenFile,
}

impl Interpreter {
    /// `self` の後に見た `now` と同じものか。
    fn still(&self, now: &Interpreter) -> bool {
        (&self.command, &self.version) == (&now.command, &now.version) && self.file.still(&now.file)
    }
}

/// 全体を作るときの進み具合。
#[derive(Default)]
pub struct Progress {
    done: AtomicUsize,
    /// 分かるまでは 0。
    total: AtomicUsize,
}

impl Progress {
    /// 処理したファイルの数と総数。総数がまだ分からなければ `None`。
    pub fn files(&self) -> Option<(usize, usize)> {
        let total = self.total.load(Ordering::Acquire);
        (total > 0).then(|| (self.done.load(Ordering::Relaxed), total))
    }
}

impl Models {
    pub fn new(root: PathBuf) -> Models {
        Models {
            shared: Arc::new(Shared {
                root,
                content: RwLock::new(Content::Nothing),
                refreshing: Mutex::default(),
                returning: Arc::default(),
            }),
            worker: Worker::new(),
        }
    }

    /// 最初の内容を作る。待っている間、`tell` を `every` ごとに呼ぶ。終わったときの進み具合を返す。
    pub fn start(&self, every: Duration, mut tell: impl FnMut(&Progress)) -> Arc<Progress> {
        let progress = Arc::new(Progress::default());
        let shared = Arc::clone(&self.shared);
        let watched = Arc::clone(&progress);
        let made = (self.worker).submit(move || shared.refresh(Instant::now(), &progress));
        made.wait(every, || tell(&watched));
        watched
    }

    /// 今の内容か、作れない理由で `show` した結果。
    pub fn with<R>(&self, show: impl FnOnce(Result<&Model, &[Problem]>) -> R) -> R {
        let content = self.current();
        show(content.result())
    }

    /// [`Models::with`] の、最後に作った内容を使うもの。設定、保存した結果、除外するファイルが変わっていなければ、ソース
    /// とテストのファイルが変わったかは確かめない。
    pub fn with_last<R>(&self, show: impl FnOnce(Result<&Model, &[Problem]>) -> R) -> R {
        {
            let content = self.shared.read();
            if let Content::Made(made) = &*content
                && made.problems.is_empty()
                && !made.unsettled
                && (made.results).still(&Results::take(&self.shared.root, &made.watched))
            {
                return show(Ok(&made.model));
            }
        }
        self.with(show)
    }

    fn current(&self) -> RwLockReadGuard<'_, Content> {
        loop {
            let arrived = Instant::now();
            let shared = Arc::clone(&self.shared);
            (self.worker)
                .submit(move || shared.refresh(arrived, &Progress::default()))
                .wait(Duration::MAX, || {});
            let content = self.shared.read();
            // 確かめた後に、他のリクエストのために作り始めて失敗したときだけ、何も無い
            if !matches!(*content, Content::Nothing) {
                return content;
            }
        }
    }
}

impl Content {
    fn result(&self) -> Result<&Model, &[Problem]> {
        match self {
            Content::Nothing => Err(&[]),
            Content::Failed(problems) => Err(problems),
            Content::Made(made) if made.problems.is_empty() => Ok(&made.model),
            Content::Made(made) => Err(&made.problems),
        }
    }
}

impl Shared {
    fn read(&self) -> RwLockReadGuard<'_, Content> {
        self.content.read().unwrap_or_else(PoisonError::into_inner)
    }

    /// 作ったものを、`arrived` より後に確かめた今の内容にする。
    fn refresh(&self, arrived: Instant, progress: &Progress) {
        let mut refreshing = (self.refreshing.lock()).unwrap_or_else(PoisonError::into_inner);
        // 待っている間に、他のリクエストが確かめ始めて終えていれば、その結果は、届いたときより新しい
        if refreshing.checked.is_some_and(|at| at >= arrived) {
            return;
        }
        let started = Instant::now();
        let changes = match &*self.read() {
            Content::Made(made) => made.changes(&self.root),
            Content::Nothing | Content::Failed(_) => Changes::Whole,
        };
        if let Changes::Nothing = changes {
            refreshing.checked = Some(started);
            return;
        }
        let mut content = (self.content.write()).unwrap_or_else(PoisonError::into_inner);
        // 途中で止まったら、次に全体を作るように、終わるまで空にしておく
        let last = std::mem::replace(&mut *content, Content::Nothing);
        let updated = match (last, changes) {
            (Content::Made(mut made), Changes::Some(changes)) => {
                match made.update(&self.root, changes) {
                    Updated::Done => Some(made),
                    Updated::Whole => {
                        refreshing.compiled = Some(made.into_compiled());
                        None
                    }
                }
            }
            (Content::Made(made), _) => {
                // 古いものと新しいものを同時に持たないように、作り直す前に手放す
                refreshing.compiled = Some(made.into_compiled());
                None
            }
            _ => None,
        };
        *content = match updated {
            Some(made) => Content::Made(made),
            None => match Made::whole(&self.root, &mut refreshing.compiled, progress) {
                Ok(made) => Content::Made(Box::new(made)),
                Err(problems) => Content::Failed(problems),
            },
        };
        drop(content);
        refreshing.checked = Some(started);
        return_memory(&self.returning);
    }
}

/// 使い終わったメモリを、OS に返させる。
///
/// mimalloc は、使い終わったメモリを、しばらく取っておいてから返す。返すのは、時間が過ぎた後に、どれかのスレッドが
/// メモリを確保するか、スレッドが終わるときなので、リクエストを待っている間は返らない。だから、その時間が過ぎた後に
/// 終わるスレッドを作る。作れなければ、返さないまま続ける。
///
/// 待っているスレッドがあれば、新しく作らず、そのスレッドがもう1度待ってから終わる。更新が続いても、待っている
/// スレッドは1つだけである。
fn return_memory(returning: &Arc<Mutex<Returning>>) {
    /// mimalloc が取っておく時間(1 秒)より、少し長い時間。
    const KEPT: Duration = Duration::from_millis(1100);
    {
        let mut state = Returning::lock(returning);
        if !matches!(*state, Returning::Idle) {
            *state = Returning::Again;
            return;
        }
        *state = Returning::Waiting;
    }
    let shared = Arc::clone(returning);
    let thread = std::thread::Builder::new().stack_size(64 * 1024);
    let spawned = thread.spawn(move || {
        loop {
            std::hint::black_box(vec![0_u8; 1024]);
            std::thread::sleep(KEPT);
            std::hint::black_box(vec![0_u8; 1024]);
            let mut state = Returning::lock(&shared);
            if let Returning::Again = *state {
                *state = Returning::Waiting;
            } else {
                *state = Returning::Idle;
                return;
            }
        }
    });
    if spawned.is_err() {
        *Returning::lock(returning) = Returning::Idle;
    }
}

/// 作ったものと、それを決めたファイルの状態。
struct Made {
    config: Arc<Config>,
    watched: Watched,
    results: Results,
    /// [`Tree::fixed`]。
    fixed: Seen,
    /// テストとソースのファイルの、調べたときの状態。
    seen: Known,
    /// 確認済みの記録のファイル。
    accepted: Look,
    scope: Scope,
    interpreter: Interpreter,
    /// 作っている間に設定などが変わったので、次に全体を作り直す。
    unsettled: bool,
    /// 変わったものが無くても、次にまた更新する。php の起動の失敗などは、他のものを直しても無くなる。
    again: bool,
    model: Model,
    /// 全体を作ったときに見つけた、読めないディレクトリの問題。
    walk_problems: Vec<Problem>,
    /// テストのディレクトリに、読めないディレクトリがあったか。
    unread_tests: bool,
    /// テストのディレクトリの検査の結果。
    test_problems: Vec<Problem>,
    accepted_problem: Option<Problem>,
    pending: Pending,
    /// ページに出すエラー。無ければ `model` を出す。
    problems: Vec<Problem>,
}

/// 変わったが、まだ作り直していないもの。エラーで途中までしか作れなかったら、次に続きを作る。
#[derive(Default)]
struct Pending {
    /// テストのディレクトリの検査をする。
    check: bool,
    /// 全てのファイルを数える。
    count_all: bool,
    /// 数えるファイル([`Entry::file`])。
    count: HashSet<u64>,
    /// テストの変わったファイル。
    tests: HashSet<PathBuf>,
    /// mutant を数えるファイル(出力に使う形のパス)。
    mutants: HashSet<String>,
}

/// [`Made::changes`] の結果。
enum Changes {
    Nothing,
    Some(Changed),
    Whole,
}

struct Changed {
    results: Results,
    tree: Tree,
    judged: bool,
    accepted: bool,
    coverage: bool,
}

enum Updated {
    Done,
    /// 全体を作り直す。
    Whole,
}

impl Made {
    /// 作った後に変わったもの。
    fn changes(&self, root: &Path) -> Changes {
        let results = Results::take(root, &self.watched);
        if self.unsettled || !self.results.settings_still(&results) {
            return Changes::Whole;
        }
        let tree = stamp::tree(root, &self.watched, &self.seen);
        if !self.fixed.still(&tree.fixed) {
            return Changes::Whole;
        }
        let changed = Changed {
            judged: !self.model.judged.is_current(root),
            accepted: !(self.accepted).still_as(&Look::at(&root.join(ptest_core::accepted::FILE))),
            coverage: !self.model.coverage.is_current(root),
            results,
            tree,
        };
        let files = !changed.tree.changed.is_empty() || changed.tree.keys.len() != self.seen.len();
        if !(files || changed.judged || changed.accepted || changed.coverage || self.again)
            && self.results.still(&changed.results)
        {
            return Changes::Nothing;
        }
        if files && !self.scope.is_plain() {
            return Changes::Whole;
        }
        Changes::Some(changed)
    }

    /// 全体を作る。
    fn whole(
        root: &Path,
        compiled: &mut Option<Compiled>,
        progress: &Progress,
    ) -> Result<Made, Vec<Problem>> {
        // 設定を決めるファイル。既定の準備ファイルは、あるかどうかで設定が変わる
        let config_files = [CONFIG_FILE, DEFAULT_BOOTSTRAP].map(|file| root.join(file));
        let config_seen = config_files.each_ref().map(|file| SeenFile::at(file));
        let config = config::load_for(root, cpu_count(), Purpose::Instrument)?;
        let config = Arc::new(config);
        let watched = Watched::of(root, &config);
        // 作る前に取る。作っている間の変更は、次に取ったものとの違いになる
        let results = Results::take(root, &watched);
        let tree = stamp::tree(root, &watched, &Known::new());
        let interpreter_file = SeenFile::at(&stamp::command(root, &config.php));
        let php = php_version::inspect(&config.php, root).map_err(|p| vec![p])?;
        let interpreter = Interpreter {
            command: config.php.clone(),
            version: php.version.clone(),
            file: interpreter_file,
        };
        let compiled = (compiled.take())
            .filter(|last| last.php.still(&interpreter))
            .map(|last| last.files)
            .unwrap_or_default();
        let mut scope = Scope::new(root, Arc::clone(&config));
        let all = scope.all();
        let mut judged = Saved::default();
        judged.refresh(root);
        // ディレクトリを見ている間に動かしたときなど、`tree` にあるのに、調べるファイルを探したときに無かったものが
        // あれば、戻っても変わったことにならないので、次に全体を作り直す
        let found: HashSet<u64> = (all.places.iter().map(|place| &place.file.absolute))
            .chain(&all.others)
            .map(|path| stamp::key(path))
            .collect();
        let missed = tree.keys.iter().any(|key| !found.contains(key));
        drop(found);
        let mut made = Made {
            unsettled: missed || all.excluded != results.excluded,
            seen: seen_in(tree.keys, tree.changed),
            fixed: tree.fixed,
            watched,
            results,
            accepted: Look::at(&root.join(ptest_core::accepted::FILE)),
            interpreter,
            again: false,
            model: Model {
                root: root.to_path_buf(),
                real_root: fs::canonicalize(root).unwrap_or_else(|_| resolve(root)),
                conditions: config.mutate_conditions,
                php,
                entries: Entries::default(),
                coverage: Coverage::default(),
                judged,
                accepted: HashMap::new(),
                judged_at: None,
            },
            walk_problems: all.problems,
            unread_tests: all.unread_tests,
            test_problems: Vec::new(),
            accepted_problem: None,
            pending: Pending {
                check: true,
                count_all: true,
                ..Pending::default()
            },
            problems: Vec::new(),
            scope,
            config,
        };
        made.read_accepted(root);
        progress.total.store(all.places.len(), Ordering::Release);
        let places: Vec<&Place> = all.places.iter().collect();
        let mut files = made
            .examine(root, &places, Some(&progress.done))
            .map_err(|p| vec![p])?;
        for (entry, _) in &mut files {
            let (file, original) = (entry.file, entry.original);
            if let Source::Target(target) = &mut entry.source {
                let known = compiled.get(&file);
                target.compiles =
                    known.and_then(|&(content, ok)| (Some(content) == original).then_some(ok));
            }
        }
        drop(compiled);
        // 読んだ全ての結果と記録で、数え終えた
        made.pending.mutants.clear();
        let skipped = resolve(root).join(ptest_runner::library::PTEST_DIR);
        let mut entries = Vec::with_capacity(files.len());
        for ((entry, state), place) in files.into_iter().zip(&all.places) {
            // リンクなどの状態は `fixed` で見る。`.ptest/` の中は見ない
            if place.file.links.is_empty()
                && place.file.unreadable.is_none()
                && !place.file.absolute.starts_with(&skipped)
            {
                made.seen.insert(entry.key, state);
            }
            entries.push(entry);
        }
        made.model.entries.change(|_| false, entries);
        made.finish(root);
        // 読んだ設定が、上で見た状態のものか
        made.unsettled |= (config_seen.iter().zip(&config_files))
            .any(|(seen, file)| !seen.still(&SeenFile::at(file)))
            || !(made.interpreter.file)
                .same(&SeenFile::at(&stamp::command(root, &made.config.php)));
        Ok(made)
    }

    /// 手放す前に、`php -l` で確かめた結果を取り出す。
    fn into_compiled(self) -> Compiled {
        let entries = self.model.entries.iter();
        Compiled {
            php: self.interpreter,
            files: entries
                .filter_map(|entry| {
                    Some((entry.file, (entry.original?, entry.target()?.compiles?)))
                })
                .collect(),
        }
    }

    /// `changed` の分を作り直す。
    fn update(&mut self, root: &Path, changed: Changed) -> Updated {
        let Changed {
            results,
            tree,
            judged,
            accepted,
            coverage,
        } = changed;
        let Some(files) = self.changed_files(tree) else {
            return Updated::Whole;
        };
        if files.places.is_empty()
            && files.gone.is_empty()
            && !(judged || accepted || coverage || self.again)
        {
            self.results = results;
            return Updated::Done;
        }
        self.again = false;
        // php のコマンドがラッパーなら、起動する php は、コマンドのファイルが変わらなくても替わる
        match php_version::inspect(&self.config.php, root) {
            Ok(php) if php == self.model.php => {}
            Ok(_) => return Updated::Whole,
            Err(problem) => {
                self.problems = vec![problem];
                self.again = true;
                return Updated::Done;
            }
        }
        if judged {
            let changed = self.model.judged.refresh(root);
            self.pending.mutants.extend(changed);
        }
        if accepted {
            self.read_accepted(root);
        }
        let places: Vec<&Place> = files.places.iter().collect();
        let examined = match self.examine(root, &places, None) {
            Ok(examined) => examined,
            Err(problem) => {
                self.problems = vec![problem];
                self.again = true;
                return Updated::Done;
            }
        };
        self.replace(examined, &files.gone);
        self.results = results;
        self.finish(root);
        Updated::Done
    }

    /// 内容の変わったファイル。内容が同じなら、見た状態だけを替える。差分では扱えないものがあれば `None`。
    fn changed_files(&mut self, tree: Tree) -> Option<ChangedFiles> {
        let mut files = ChangedFiles::default();
        if tree.keys.len() != self.seen.len()
            || (tree.changed.iter()).any(|(path, _)| !self.seen.contains_key(&stamp::key(path)))
        {
            let now: HashSet<u64> = tree.keys.into_iter().collect();
            let gone = self.seen.keys().filter(|key| !now.contains(key));
            files.gone = gone.copied().collect();
        }
        let mut places = Vec::with_capacity(tree.changed.len());
        for (path, state) in tree.changed {
            places.push((self.scope.place(path)?, state));
        }
        let entries = &self.model.entries;
        let same = parallel::each(cpu_count().get(), places.len(), |index| {
            let (place, _) = &places[index];
            let before = entries.get(&path_text(&place.file.path));
            before
                .and_then(|entry| entry.original)
                .is_some_and(|original| {
                    fs::read(&place.file.absolute)
                        .is_ok_and(|now| Fingerprint::of(&now) == original)
                })
        });
        for ((place, state), same) in places.into_iter().zip(same) {
            if same || !place.used() {
                self.seen.insert(stamp::key(&place.file.absolute), state);
            } else {
                files.places.push(place);
            }
        }
        Some(files)
    }

    /// `places` を調べる。mutant の結果のあるファイルは、画面に出す mutant も数える。
    fn examine(
        &self,
        root: &Path,
        places: &[&Place],
        done: Option<&AtomicUsize>,
    ) -> Result<Vec<(Entry, State)>, Problem> {
        if places.is_empty() {
            return Ok(Vec::new());
        }
        let model = &self.model;
        let resolved = resolve(root);
        let survey = Survey {
            done,
            ..self.survey(root)
        };
        let judged: HashSet<&str> = model.judged.files().collect();
        survey.examine(
            places,
            |place| judged.contains(&*path_text(&place.file.path)),
            |place, examined, found| {
                let state = State::of(&examined.look);
                let entry = entry(root, &resolved, &model.real_root, place, examined);
                let mutants = found.map(|found| self.mutants(&entry.path, &found));
                let entry = Entry {
                    mutants: mutants.unwrap_or_default(),
                    ..entry
                };
                (entry, state)
            },
        )
    }

    fn survey<'s>(&'s self, root: &'s Path) -> Survey<'s> {
        Survey {
            root,
            config: &self.config,
            syntax: self.model.php.syntax,
            threads: cpu_count(),
            done: None,
        }
    }

    fn mutants(&self, path: &str, found: &Mutations) -> MutantCounts {
        let model = &self.model;
        count(shown(&model.judged, &model.accepted, path, found).into_iter())
    }

    /// 調べ直したファイル `examined` を入れて、無くなったファイル `gone`([`Entry::key`])を除く。
    fn replace(&mut self, examined: Vec<(Entry, State)>, gone: &HashSet<u64>) {
        let Made {
            model,
            pending,
            seen,
            test_problems,
            ..
        } = self;
        let mut touch = |before: Option<&Entry>, now: Option<&Entry>| {
            let Some(entry) = now.or(before) else { return };
            let of = |entry: Option<&Entry>| entry.is_some_and(|entry| entry.test.is_some());
            // 誤りの文面は、名前を宣言した行と回数でも変わる
            pending.check |= of(before)
                || of(now)
                || !test_problems.is_empty()
                || before.map(|entry| &entry.names) != now.map(|entry| &entry.names);
            if of(before) || of(now) {
                let tests = |entry: Option<&Entry>| {
                    let test = entry.and_then(|entry| entry.test.as_ref());
                    test.map(|test| test.tests.clone()).unwrap_or_default()
                };
                if tests(before) != tests(now) {
                    let place = entry.place.as_ref();
                    let path = place.map_or(Path::new(&entry.path), |place| &place.path);
                    pending.tests.insert(path.to_path_buf());
                }
            }
            let before = before.and_then(Entry::shape);
            let now = now.and_then(Entry::shape);
            (model.coverage).reshape(entry.file, before, now.map(|shape| &**shape));
            pending.count.insert(entry.file);
        };
        seen.retain(|key, _| !gone.contains(key));
        for entry in model
            .entries
            .iter()
            .filter(|entry| gone.contains(&entry.key))
        {
            touch(Some(entry), None);
        }
        let mut entries = Vec::with_capacity(examined.len());
        for (entry, state) in examined {
            touch(model.entries.get(&entry.path), Some(&entry));
            pending.mutants.remove(&entry.path);
            seen.insert(entry.key, state);
            entries.push(entry);
        }
        (model.entries).change(|entry| gone.contains(&entry.key), entries);
    }

    /// 確認済みの記録を読む。変わった記録の mutant のあるファイルは、数え直す。
    fn read_accepted(&mut self, root: &Path) {
        let model = &mut self.model;
        // 読む前に見る。読んでいる間に変われば、次に見たときに違う
        self.accepted = Look::at(&root.join(ptest_core::accepted::FILE));
        match ptest_core::accepted::load(root) {
            Ok(records) => {
                self.accepted_problem = None;
                let now: HashMap<String, String> = (records.into_iter())
                    .map(|record| (record.id, record.function_hash))
                    .collect();
                let changed = |id: &str| model.accepted.get(id) != now.get(id);
                for file in model.judged.files() {
                    let mut functions = model.judged.of(file);
                    if functions.any(|f| f.mutants.iter().any(|mutant| changed(&mutant.id))) {
                        self.pending.mutants.insert(file.to_owned());
                    }
                }
                model.accepted = now;
            }
            Err(problem) => self.accepted_problem = Some(problem),
        }
    }

    /// 変わったファイルの分の残りを作り直して、ページに出すエラーを決める。
    fn finish(&mut self, root: &Path) {
        self.problems = match self.finished(root) {
            Ok(()) => Vec::new(),
            Err(problems) => problems,
        };
        self.again = !self
            .problems
            .iter()
            .all(|problem| only_from_files(problem.kind));
    }

    /// 起動し直したサーバーと同じ順番で、同じエラーにする。
    fn finished(&mut self, root: &Path) -> Result<(), Vec<Problem>> {
        self.surveyed(root)?;
        self.lint(root).map_err(|p| vec![p])?;
        self.cover(root);
        if self.model.coverage.used() == 0 {
            return Err(vec![no_coverage()]);
        }
        if let Some(problem) = &self.accepted_problem {
            return Err(vec![problem.clone()]);
        }
        self.count_mutants().map_err(|p| vec![p])?;
        let entries = &self.model.entries;
        // 保存した結果は、`path_text` のパスで指す
        let shown: HashSet<u64> = (entries.iter())
            .filter(|entry| entry.is_shown())
            .map(|entry| xxh64(entry.path.as_bytes()))
            .collect();
        self.model.judged_at = self.model.judged.saved_at(|file| shown.contains(&file));
        Ok(())
    }

    /// テストのディレクトリの検査と、ソースごとの誤り。
    fn surveyed(&mut self, root: &Path) -> Result<(), Vec<Problem>> {
        if self.pending.check {
            self.test_problems = self.check_tests(root).err().unwrap_or_default();
            // 解析のスレッドを作れなかったときなどは、次にまた検査する
            self.pending.check = !(self.test_problems.iter()).all(|p| only_from_files(p.kind));
        }
        let mut problems = self.test_problems.clone();
        problems.extend(self.walk_problems.iter().cloned());
        let entries = &self.model.entries;
        problems.extend(entries.iter().filter_map(|entry| match &entry.source {
            Source::Failed(problem) => Some((**problem).clone()),
            _ => None,
        }));
        let sizes = entries
            .iter()
            .filter_map(|entry| Some((entry.path.as_str(), entry.target()?.size)));
        problems.extend(survey::too_many_lines(sizes));
        if problems.is_empty() {
            Ok(())
        } else {
            Err(survey::sorted(problems))
        }
    }

    fn check_tests(&self, root: &Path) -> Result<(), Vec<Problem>> {
        let entries = &self.model.entries;
        let mut names = HashSet::new();
        let mut doubtful = self.unread_tests;
        for entry in entries.iter() {
            if let Some(test) = &entry.test {
                doubtful |= test.doubtful || !test.parsed;
                for name in &entry.names {
                    doubtful |= !names.insert(*name);
                }
            }
        }
        let sharing: Vec<SourceFile> = (entries.iter())
            .filter(|entry| entry.test.is_none())
            .filter(|entry| entry.names.iter().any(|name| names.contains(name)))
            .map(|entry| self.file(root, entry))
            .collect();
        if doubtful || !sharing.is_empty() {
            self.survey(root).check_tests(sharing)
        } else {
            Ok(())
        }
    }

    fn file(&self, root: &Path, entry: &Entry) -> SourceFile {
        let plain = || plain(&resolve(root), &self.model.real_root, &entry.path);
        (entry.place.as_ref()).map_or_else(plain, |place| (**place).clone())
    }

    /// まだ確かめていないファイルを、php がコンパイルできるか確かめる。
    fn lint(&mut self, root: &Path) -> Result<(), Problem> {
        let model = &mut self.model;
        let unknown: Vec<u64> = (model.entries.iter())
            .filter(|entry| {
                entry
                    .target()
                    .is_some_and(|target| target.compiles.is_none())
            })
            .map(|entry| entry.file)
            .collect();
        let entry = |file: &u64| model.entries.of(*file);
        let reals: Vec<PathBuf> = unknown
            .iter()
            .filter_map(entry)
            .map(|entry| model.real(entry))
            .collect();
        let paths: Vec<&Path> = reals.iter().map(PathBuf::as_path).collect();
        let workers = self.config.workers.get();
        let failed = ptest_runner::coverage::lint_sources(&self.config.php, root, workers, &paths)?;
        let looks = parallel::each(cpu_count().get(), reals.len(), |index| {
            State::of(&Look::at(&reals[index]))
        });
        for (index, (file, now)) in unknown.iter().zip(looks).enumerate() {
            let Some(entry) = model.entries.of_mut(*file) else {
                continue;
            };
            let key = entry.key;
            if let Some(state) = self.seen.get_mut(&key)
                && !state.is_same(&now)
            {
                // 確かめる前に変わったので、どちらの内容を確かめたか分からない。次に、読み直して確かめ直す
                *state = state.doubted();
                entry.original = None;
            }
            if let Source::Target(target) = &mut entry.source {
                target.compiles = Some(failed.binary_search(&index).is_err());
            }
        }
        Ok(())
    }

    /// 保存したカバレッジを今のものに合わせて、通った数の変わったファイルを数える。
    fn cover(&mut self, root: &Path) {
        let Model {
            php,
            entries,
            coverage,
            ..
        } = &mut self.model;
        let tests = entries.iter().filter_map(|entry| {
            let test = entry.test.as_ref().filter(|test| test.is_test_file)?;
            let place = entry.place.as_ref();
            let path = place.map_or(Path::new(&entry.path), |place| &place.path);
            Some((path.to_path_buf(), &test.tests[..]))
        });
        let pending = &mut self.pending;
        let moved = coverage.refresh(root, php, entries, tests, &pending.tests);
        pending.tests.clear();
        pending.count.extend(moved);
        let all = std::mem::take(&mut pending.count_all);
        let wanted = std::mem::take(&mut pending.count);
        let counted: Vec<Counted<'_>> = (entries.iter())
            .filter(|entry| all || wanted.contains(&entry.file))
            .filter_map(|entry| {
                let target = entry.target()?;
                Some(Counted {
                    file: entry.file,
                    lines: &target.lines,
                    branches: target.branches as usize,
                    shape: &target.shape,
                    anonymous: target.anonymous as usize,
                })
            })
            .collect();
        let counts = coverage.count(&counted);
        let counts: Vec<(u64, Counts)> = counted
            .iter()
            .map(|counted| counted.file)
            .zip(counts)
            .collect();
        for (file, counts) in counts {
            if let Some(entry) = entries.of_mut(file) {
                entry.counts = counts;
            }
        }
    }

    /// 結果か確認済みの記録の変わったファイルの、画面に出す mutant を数える。
    fn count_mutants(&mut self) -> Result<(), Problem> {
        if self.pending.mutants.is_empty() {
            return Ok(());
        }
        let model = &self.model;
        let files: Vec<(&Entry, PathBuf)> = (self.pending.mutants.iter())
            .filter_map(|path| model.entries.get(path))
            .filter(|entry| entry.target().is_some())
            .map(|entry| (entry, model.real(entry)))
            .collect();
        let paths: Vec<(&Path, &Path)> = files
            .iter()
            .map(|(entry, real)| (model.display(entry), &**real))
            .collect();
        let found = over_mutations(
            &paths,
            model.php.syntax,
            model.conditions,
            cpu_count(),
            |at, found| self.mutants(&files[at].0.path, found),
        )
        .map_err(|error| {
            Problem::new(
                ProblemKind::Internal,
                format!("Cannot create a parsing thread ({error}). Check memory and process limits (e.g. ulimit)."),
                Vec::new(),
            )
        })?;
        let counted: Vec<_> = (files.iter().zip(found))
            .map(|((entry, _), (read, counts))| {
                (
                    entry.path.clone(),
                    read == entry.original,
                    counts.unwrap_or_default(),
                )
            })
            .collect();
        for (path, same, counts) in counted {
            let Some(entry) = self.model.entries.get_mut(&path) else {
                continue;
            };
            entry.mutants = counts;
            if !same && let Some(state) = self.seen.get_mut(&entry.key) {
                // 調べた後に変わった。次に、読み直して数え直す
                *state = state.doubted();
                entry.original = None;
            }
        }
        self.pending.mutants.clear();
        Ok(())
    }
}

#[derive(Default)]
struct ChangedFiles {
    /// 調べ直すもの。
    places: Vec<Place>,
    /// 無くなったファイルの [`Entry::key`]。
    gone: HashSet<u64>,
}

fn seen_in(keys: Vec<u64>, files: Vec<(PathBuf, State)>) -> Known {
    let states = files.into_iter().map(|(_, state)| state);
    // 何も知らなければ、全てのファイルを返すので、`keys` と同じ順に並ぶ
    keys.into_iter().zip(states).collect()
}

fn entry(
    root: &Path,
    resolved: &Path,
    real_root: &Path,
    place: &Place,
    examined: Examined,
) -> Entry {
    let file = &place.file;
    let path = path_text(&file.path);
    let place = (*file != plain(resolved, real_root, &path)).then(|| Box::new(file.clone()));
    let source = match examined.source {
        Sourced::Unused => Source::Unused,
        Sourced::ShortTag => Source::ShortTag,
        Sourced::Failed(problem) => Source::Failed(Box::new(problem)),
        Sourced::Target { outline, size } => Source::Target(Target {
            shape: store::pack_shape(&outline.shape).into(),
            anonymous: u32::try_from(outline.shape.anonymous.len()).unwrap_or(u32::MAX),
            branches: u32::try_from(outline.branches.len()).unwrap_or(u32::MAX),
            lines: outline.lines.into(),
            size,
            compiles: None,
        }),
    };
    Entry {
        key: stamp::key(&file.absolute),
        file: xxh64(stored_path(root, &file.path).as_os_str().as_encoded_bytes()),
        place,
        path,
        original: examined.original,
        names: examined.names.into(),
        test: examined.test.map(Box::new),
        source,
        counts: Counts::default(),
        mutants: MutantCounts::default(),
    }
}

/// ルートの下の、リンクを通らずに見つけた通常のファイル `path`。
fn plain(resolved: &Path, real_root: &Path, path: &str) -> SourceFile {
    SourceFile {
        path: PathBuf::from(path),
        absolute: resolved.join(path),
        real: real_root.join(path),
        unreadable: None,
        utf8_path: true,
        aliases: Vec::new(),
        links: Vec::new(),
    }
}

/// 元のファイルが変わらなければ、必ずまた同じになるエラーか。php の起動の失敗などは、他のものを直しても無くなる。
fn only_from_files(kind: ProblemKind) -> bool {
    matches!(
        kind,
        ProblemKind::Syntax
            | ProblemKind::DuplicateName
            | ProblemKind::Attribute
            | ProblemKind::Accepted
            | ProblemKind::NoCoverage
    )
}

impl Models {
    /// 短い開始タグ `<?` があるので計装の対象にしなかったファイル(出力に使う形のパス)。
    pub fn short_tag_files(&self) -> Vec<PathBuf> {
        self.with_made(|model| {
            (model.entries.iter())
                .filter(|entry| matches!(entry.source, Source::ShortTag))
                .map(|entry| model.display(entry).to_path_buf())
                .collect()
        })
    }

    /// 起動のときに作った内容を作れない理由。
    pub fn problems(&self) -> Vec<Problem> {
        self.shared
            .read()
            .result()
            .err()
            .unwrap_or_default()
            .to_vec()
    }

    fn with_made<R: Default>(&self, show: impl FnOnce(&Model) -> R) -> R {
        self.shared.read().result().map(show).unwrap_or_default()
    }
}

/// 内容を作り、変わったものを確かめる、1つのスレッド。使ったメモリを、次に作るときに使い回す。
struct Worker(Option<Sender<Job>>);

type Job = Box<dyn FnOnce() + Send>;

/// [`Worker::submit`] に渡した仕事の終わり。
struct Submitted(Receiver<std::thread::Result<()>>);

impl Worker {
    fn new() -> Worker {
        let (sender, jobs) = mpsc::channel::<Job>();
        let thread = std::thread::Builder::new().spawn(move || {
            for job in jobs {
                job();
            }
        });
        // 作れなければ、頼んだスレッドで行う
        Worker(thread.is_ok().then_some(sender))
    }

    fn submit(&self, work: impl FnOnce() + Send + 'static) -> Submitted {
        let (sender, done) = mpsc::channel();
        let job: Job = Box::new(move || {
            // 待つ側がいなくなっていても、することは無い
            let _ignored = sender.send(catch_unwind(AssertUnwindSafe(work)));
        });
        match &self.0 {
            Some(jobs) => {
                if let Err(mpsc::SendError(job)) = jobs.send(job) {
                    job();
                }
            }
            None => job(),
        }
        Submitted(done)
    }
}

impl Submitted {
    /// 終わるまで、`every` ごとに `meanwhile` を呼びながら待つ。
    fn wait(self, every: Duration, mut meanwhile: impl FnMut()) {
        loop {
            match self.0.recv_timeout(every) {
                Ok(done) => return done.unwrap_or_else(|panic| resume_unwind(panic)),
                Err(mpsc::RecvTimeoutError::Timeout) => meanwhile(),
                // 仕事は、終わるか止まるかを必ず送る
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
            }
        }
    }
}
