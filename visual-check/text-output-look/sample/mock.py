"""Mock outputs of `ptest run` with one failure, in three decoration styles. usage: mock.py A|B|C"""
import sys

R = "\x1b[0m"
B = "\x1b[1m"
D = "\x1b[2m"
RED = "\x1b[31m"
GRN = "\x1b[32m"
YEL = "\x1b[33m"
CYN = "\x1b[36m"
GRY = "\x1b[90m"
BG_RED = "\x1b[41;97;1m"
BG_GRN = "\x1b[42;30;1m"
BG_YEL = "\x1b[43;30;1m"

style = sys.argv[1]
out = []
p = out.append

if style == "A":
    p("")
    p(f"{RED}{B}✗ 失敗{R}  Tests\\Unit\\Money\\add_sums_the_amounts")
    p(f"  {GRY}場所{R}  tests/Unit/MoneyTest.php:25")
    p(f"  {YEL}[assertion]{R} assert_same: 2つの値が === で同じではありません")
    p(f"    {CYN}-->{R} tests/Unit/MoneyTest.php:27")
    p(f"    {GRY}期待した値:{R} {GRN}301{R}")
    p(f"    {GRY}実際の値:  {R} {RED}300{R}")
    p(f"    {GRY}呼び出しの履歴:{R}")
    p(f"      {GRY}tests/Unit/MoneyTest.php:27{R} Tests\\Unit\\Money\\add_sums_the_amounts")
    p("")
    p(f"{GRY}{'─' * 60}{R}")
    p(f"対象 21 件  {GRN}✓ 成功 19{R}  {RED}{B}✗ 失敗 1{R}  {YEL}○ スキップ 1{R}  {GRY}未実行 0{R}")
    p(f"{GRY}deprecation 0 件、失敗にしなかった warning と notice 0 件{R}")
    p(f"{GRY}時間 87.3 ms、ワーカー 5{R}")
elif style == "B":
    p("")
    p(f" {RED}✗{R} tests/Unit/MoneyTest.php            {GRY}9 件{R}  {RED}✗ 1{R}")
    p(f" {GRN}✓{R} tests/Unit/CartTest.php             {GRY}6 件{R}  {YEL}○ 1{R}")
    p(f" {GRN}✓{R} tests/Unit/CounterTest.php          {GRY}1 件{R}")
    p(f" {GRN}✓{R} tests/Unit/IsolatedCounterTest.php  {GRY}1 件{R}")
    p(f" {GRN}✓{R} tests/Integration/OrderRepositoryTest.php  {GRY}4 件{R}")
    p("")
    p(f"{RED}{B}── 失敗 ─────────────────────────────────────────────────{R}")
    p("")
    p(f" {RED}{B}✗{R} {B}Tests\\Unit\\Money\\add_sums_the_amounts{R}  {GRY}tests/Unit/MoneyTest.php:25{R}")
    p(f"   {YEL}assert_same{R}: 2つの値が === で同じではありません  {GRY}tests/Unit/MoneyTest.php:27{R}")
    p(f"   {GRN}- 期待 301{R}")
    p(f"   {RED}+ 実際 300{R}")
    p(f"   {GRY}at tests/Unit/MoneyTest.php:27 Tests\\Unit\\Money\\add_sums_the_amounts{R}")
    p("")
    p(f" {B}21 件{R}  {GRN}19 成功{R}  {RED}{B}1 失敗{R}  {YEL}1 スキップ{R}  {GRY}0 未実行{R}   {GRY}87.3 ms  ワーカー 5{R}")
    p(f" {GRY}deprecation 0  失敗にしなかった warning と notice 0{R}")
elif style == "C":
    p("")
    p(f" {BG_GRN} PASS {R} tests/Unit/CartTest.php {GRY}(6){R}  {BG_YEL} SKIP {R} {GRY}1{R}")
    p(f" {BG_RED} FAIL {R} tests/Unit/MoneyTest.php {GRY}(9){R}")
    p(f" {BG_GRN} PASS {R} tests/Integration/OrderRepositoryTest.php {GRY}(4){R}")
    p(f" {BG_GRN} PASS {R} tests/Unit/CounterTest.php {GRY}(1){R}")
    p(f" {BG_GRN} PASS {R} tests/Unit/IsolatedCounterTest.php {GRY}(1){R}")
    p("")
    p(f" {BG_RED} FAIL {R} {B}Tests\\Unit\\Money\\add_sums_the_amounts{R}")
    p(f"  {RED}assert_same: 2つの値が === で同じではありません{R}")
    p(f"  {GRN}期待した値 301{R}   {RED}実際の値 300{R}")
    p("")
    p(f"  {GRY}at{R} tests/Unit/MoneyTest.php:27")
    p(f"  {GRY}   25{R} {GRY}▕{R} function add_sums_the_amounts(): void")
    p(f"  {GRY}   26{R} {GRY}▕{R} {{")
    p(f"  {RED}➜  27{R} {GRY}▕{R}     assert_same(301, (new Money(100))->add(new Money(200))->amount);")
    p(f"  {GRY}   28{R} {GRY}▕{R} }}")
    p("")
    p(f"  {GRY}呼び出しの履歴{R}")
    p(f"  {GRY}1{R} tests/Unit/MoneyTest.php:27 Tests\\Unit\\Money\\add_sums_the_amounts")
    p("")
    p(f"  {B}テスト{R}  {RED}失敗 1{R}、{YEL}スキップ 1{R}、{GRN}成功 19{R}、{GRY}未実行 0 (21 件){R}")
    p(f"  {B}注意{R}    {GRY}deprecation 0、失敗にしなかった warning と notice 0{R}")
    p(f"  {B}時間{R}    87.3 ms {GRY}(ワーカー 5){R}")
elif style in ("D", "E"):
    def row(ok, path, n, extra=""):
        if style == "D":
            mark = f"{GRN}✓{R}" if ok else f"{RED}✗{R}"
        else:
            mark = f"{BG_GRN} PASS {R}" if ok else f"{BG_RED} FAIL {R}"
        p(f" {mark} {path:<44}{GRY}{n} 件{R}{extra}")
    p("")
    row(False, "tests/Unit/MoneyTest.php", 9, f"  {RED}✗ 1{R}")
    row(True, "tests/Unit/CartTest.php", 6, f"  {YEL}○ 1{R}")
    row(True, "tests/Unit/CounterTest.php", 1)
    row(True, "tests/Unit/IsolatedCounterTest.php", 1)
    row(True, "tests/Integration/OrderRepositoryTest.php", 4)
    p("")
    p(f"{RED}{B}── 失敗 ─────────────────────────────────────────────────{R}")
    p("")
    head = f"{RED}{B}✗{R}" if style == "D" else f"{BG_RED} FAIL {R}"
    p(f" {head} {B}Tests\\Unit\\Money\\add_sums_the_amounts{R}  {GRY}tests/Unit/MoneyTest.php:25{R}")
    p(f"   {YEL}assert_same{R}: 2つの値が === で同じではありません")
    p(f"   {GRN}- 期待 301{R}")
    p(f"   {RED}+ 実際 300{R}")
    p("")
    p(f"   {GRY}at{R} tests/Unit/MoneyTest.php:27")
    p(f"   {GRY}   25{R} {GRY}│{R} function add_sums_the_amounts(): void")
    p(f"   {GRY}   26{R} {GRY}│{R} {{")
    p(f"   {RED}➜  27{R} {GRY}│{R}     assert_same(301, (new Money(100))->add(new Money(200))->amount);")
    p(f"   {GRY}   28{R} {GRY}│{R} }}")
    p("")
    p(f"   {GRY}呼び出しの履歴{R}")
    p(f"   {GRY}tests/Unit/MoneyTest.php:27 Tests\\Unit\\Money\\add_sums_the_amounts{R}")
    p("")
    p(f" {B}21 件{R}  {GRN}19 成功{R}  {RED}{B}1 失敗{R}  {YEL}1 スキップ{R}  {GRY}0 未実行{R}   {GRY}87.3 ms  ワーカー 5{R}")
    p(f" {GRY}deprecation 0  失敗にしなかった warning と notice 0{R}")
print("\n".join(out))
