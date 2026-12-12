//! 値の違いの計算(`Ptest\Internal\Difference`)が、等しさの判定(`Equality::equals()`)と食い違わないことを、
//! ランダムに組み合わせた値で確かめる。書き出したライブラリを読み込んだ php で実行する。

use std::fs;
use std::process::Command;

use serde_json::Value;

/// 乱数の種 `$seed` から `$cases` 件の値の組を作り、組ごとに確かめて、結果を JSON の1行で出す。
const FUZZ: &str = r#"
use Ptest\Internal\{Difference, DifferenceView, Equality};

enum Suit: string { case Hearts = 'h'; case Spades = 's'; }

class PBase
{
    public function __construct(private mixed $hidden = null, protected mixed $prot = null) {}
}

#[\AllowDynamicProperties]
final class PChild extends PBase
{
    public mixed $self = null;

    public function __construct(private mixed $hidden, mixed $parentHidden, public mixed $pub = null)
    {
        parent::__construct($parentHidden, 'p');
    }
}

final class POther { public mixed $x = null; }

/**
 * 値を作る。`$m` があれば、同じ種で作る値を、ときどき変える(`$rate` の割合)。`$reorder` なら、map のキーの
 * 並びを入れ替える(等しさは変わらない)。
 */
final class Gen
{
    private int $nodes = 0;

    public function __construct(private \Random\Randomizer $r, private ?\Random\Randomizer $m, private float $rate, private bool $reorder) {}

    private function mutate(): bool
    {
        return $this->m !== null && $this->rate > 0.0 && $this->m->getFloat(0, 1) < $this->rate;
    }

    public function value(int $depth): mixed
    {
        $this->nodes++;
        $kind = $depth >= 4 || $this->nodes > 200 ? $this->r->getInt(0, 6) : $this->r->getInt(0, 13);
        switch ($kind) {
            case 0:
            case 1:
                $v = $this->r->getInt(-3, 3);
                if ($this->mutate()) {
                    return match ($this->m->getInt(0, 3)) { 0 => $v + 1, 1 => (float) $v, 2 => (string) $v, default => null };
                }
                return $v;
            case 2:
                $v = $this->r->getInt(0, 2) === 0 ? NAN : $this->r->getFloat(-2, 2);
                return $this->mutate() ? $v + 1.0 : $v;
            case 3:
                $v = ['a', 'b', '', "x\0y", 'é', '1'][$this->r->getInt(0, 5)];
                return $this->mutate() ? $v . 'z' : $v;
            case 4:
                $lines = [];
                $n = $this->r->getInt(1, 8);
                for ($i = 0; $i < $n; $i++) {
                    $lines[] = ['l', 'm', "\r", "e\e[1m", ''][$this->r->getInt(0, 4)] . $i;
                }
                if ($this->mutate()) {
                    $j = $this->m->getInt(0, $n - 1);
                    match ($this->m->getInt(0, 2)) {
                        0 => $lines[$j] .= 'X',
                        1 => array_splice($lines, $j, 1),
                        default => array_splice($lines, $j, 0, ['new']),
                    };
                }
                return implode($this->r->getInt(0, 3) === 0 ? "\r\n" : "\n", $lines) . ($this->r->getInt(0, 1) ? "\n" : '');
            case 5:
                $v = [true, false, null][$this->r->getInt(0, 2)];
                return $this->mutate() ? !$v : $v;
            case 6:
                $v = [Suit::Hearts, Suit::Spades][$this->r->getInt(0, 1)];
                return $this->mutate() ? ($v === Suit::Hearts ? Suit::Spades : Suit::Hearts) : $v;
            case 7:
            case 8:
                $list = [];
                for ($i = 0, $n = $this->r->getInt(0, 6); $i < $n; $i++) {
                    $list[] = $this->value($depth + 1);
                }
                if ($this->mutate() && $list !== []) {
                    $j = $this->m->getInt(0, count($list) - 1);
                    $this->m->getInt(0, 1) === 0 ? array_splice($list, $j, 1) : array_splice($list, $j, 0, [$this->m->getInt(0, 9)]);
                }
                return $list;
            case 9:
            case 10:
                $map = [];
                for ($i = 0, $n = $this->r->getInt(0, 6); $i < $n; $i++) {
                    $map[['k', 'n', '0', '1', 'é'][$this->r->getInt(0, 4)] . $i] = $this->value($depth + 1);
                }
                if ($this->mutate()) {
                    if ($this->m->getInt(0, 1) === 0 && $map !== []) {
                        unset($map[array_keys($map)[$this->m->getInt(0, count($map) - 1)]]);
                    } else {
                        $map['extra'] = 1;
                    }
                }
                if ($this->reorder && $this->m !== null && $this->m->getInt(0, 2) === 0) {
                    $reordered = [];
                    foreach ($this->m->shuffleArray(array_keys($map)) as $k) {
                        $reordered[$k] = $map[$k];
                    }
                    $map = $reordered;
                }
                return $map;
            case 11:
                $o = new PChild($this->value($depth + 1), $this->value($depth + 1), $this->value($depth + 1));
                if ($this->r->getInt(0, 3) === 0) {
                    $o->self = $o;
                }
                if ($this->r->getInt(0, 4) === 0) {
                    $o->dyn = 1;
                }
                if ($this->mutate()) {
                    $x = new POther();
                    $x->x = 1;
                    return $x;
                }
                return $o;
            case 12:
                $t = $this->r->getInt(0, 100000);
                $d = $this->r->getInt(0, 1) ? new \DateTimeImmutable('@' . $t) : new \DateTime('@' . $t);
                return $this->mutate() ? $d->modify('+1 second') : $d;
            default:
                $inner = [$this->value($depth + 1), $this->value($depth + 1)];
                if ($this->mutate()) {
                    $inner[] = 'more';
                }
                return new \ArrayObject($inner);
        }
    }
}

$equal = $unequal = 0;
$problems = [];
for ($i = 0; $i < $cases; $i++) {
    $s = $seed * 1_000_003 + $i;
    $rate = [0.0, 0.0, 0.01, 0.03, 0.1][$i % 5];
    $a = (new Gen(new \Random\Randomizer(new \Random\Engine\Mt19937($s)), null, 0.0, false))->value(0);
    $b = (new Gen(new \Random\Randomizer(new \Random\Engine\Mt19937($s)), new \Random\Randomizer(new \Random\Engine\Mt19937($s + 7)), $rate, $i % 3 === 0))->value(0);
    $oracle = Equality::equals($a, $b);
    $oracle ? $equal++ : $unequal++;
    // 一番外側を配列で包み、どんな値の組でも差分を作る
    $difference = Difference::of([$a], [$b]);
    $entries = DifferenceView::entries($difference);
    [$lineE, $lineA] = DifferenceView::lines($difference);
    $found = [];
    if (($entries !== []) === $oracle) {
        $found[] = 'equals ' . var_export($oracle, true) . ' and ' . count($entries) . ' differences';
    }
    foreach ($entries as $entry) {
        if (isset($entry['expected'], $entry['actual']) && $entry['expected'] === $entry['actual']) {
            $found[] = 'shown the same: ' . $entry['expected'];
        }
        if (strlen($entry['path'] ?? '') > 2000) {
            $found[] = 'path over 2000 bytes';
        }
    }
    foreach ([...$lineE, ...$lineA] as $line) {
        if (strlen($line) > 1995 || preg_match('/[\x00-\x1F\x7F]/', $line) === 1) {
            $found[] = 'text line: ' . substr($line, 0, 100);
        }
    }
    if ($found !== [] && count($problems) < 5) {
        $problems[] = "case {$i}: " . implode('; ', $found);
    }
}
echo json_encode(['equal' => $equal, 'unequal' => $unequal, 'problems' => $problems], JSON_INVALID_UTF8_SUBSTITUTE), "\n";
"#;

#[test]
fn differences_agree_with_equality_on_random_values() {
    let dir = tempfile::tempdir().expect("一時ディレクトリを作れる");
    let library = ptest_runner::library::export(dir.path()).expect("ライブラリを書き出せる");
    let entry = library.join("ptest.php");
    let entry = entry.to_str().expect("一時ディレクトリのパスは UTF-8");
    // 入口は値の違いのファイルを読み込まない(`assert_eq` が失敗したときに読み込む)
    let src = library.join("src");
    let src = src.to_str().expect("一時ディレクトリのパスは UTF-8");
    let script = dir.path().join("fuzz.php");
    fs::write(
        &script,
        format!("<?php\ndeclare(strict_types=1);\nrequire '{entry}';\nrequire_once '{src}/difference.php';\nrequire_once '{src}/difference_view.php';\n$seed = (int) $argv[1];\n$cases = (int) $argv[2];\n{FUZZ}"),
    )
    .expect("スクリプトを書ける");

    for seed in [1, 2, 3] {
        let output = Command::new("php")
            .args(["-d", "error_reporting=E_ALL&~E_DEPRECATED"])
            .arg(&script)
            .args([seed.to_string(), "3000".to_owned()])
            .output()
            .expect("php を起動できる");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success(),
            "{stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let result: Value =
            serde_json::from_str(stdout.trim()).unwrap_or_else(|e| panic!("{e}: {stdout}"));
        assert_eq!(
            result["problems"],
            Value::Array(Vec::new()),
            "種 {seed}: {result}"
        );
        // 等しい組と等しくない組の両方を、十分に確かめている
        let count = |key: &str| result[key].as_u64().unwrap_or_default();
        assert_eq!(count("equal") + count("unequal"), 3000, "{result}");
        assert!(
            count("equal") >= 500 && count("unequal") >= 500,
            "種 {seed}: {result}"
        );
    }
}
