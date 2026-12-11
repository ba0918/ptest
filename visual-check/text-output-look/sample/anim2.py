"""Animated mocks at scale. usage: anim2.py run-all|run-problems|mutate [freeze-seconds]"""
import random
import sys
import time

R = "\x1b[0m"
B = "\x1b[1m"
RED = "\x1b[31m"
GRN = "\x1b[32m"
YEL = "\x1b[33m"
CYN = "\x1b[36m"
GRY = "\x1b[90m"
SPIN = "◐◓◑◒"
UP = "\x1b[1A"
CLR = "\x1b[2K"

mode = sys.argv[1]
FREEZE = float(sys.argv[2]) if len(sys.argv) > 2 else -1
random.seed(3)
WORKERS = 10
STEPS = 50
start = time.time()


def w(s):
    sys.stdout.write(s)
    sys.stdout.flush()


def bar(done, total, width=30):
    full = done * width // total
    return f"{GRN}{'━' * full}{R}{GRY}{'━' * (width - full)}{R}"


AREAS = ["Feature\\Auth", "Feature\\Billing", "Unit\\Domain\\Order", "Unit\\Domain\\Money", "Feature\\Api\\Users",
         "Unit\\Support", "Feature\\Admin", "Unit\\Domain\\Cart", "Feature\\Api\\Orders", "Unit\\Mail"]
FILES = [f"tests/{a.replace(chr(92), '/')}/{n}Test.php" for a in AREAS for n in
         ["Login", "Register", "Invoice", "Refund", "Show", "Index", "Update", "Delete", "Policy", "Notify", "Export", "Import"]]
TESTS = [f"Tests\\{a}\\{n}" for a in AREAS for n in
         ["guest_is_redirected", "valid_input_is_saved", "total_includes_tax", "duplicate_email_is_rejected",
          "admin_can_see_the_list", "page_is_paginated", "missing_record_returns_404"]]


def live_area(step, done, total, counts, unit):
    spin = SPIN[step % len(SPIN)]
    elapsed = step * 0.1
    remaining = max(0.0, (STEPS - step) * 0.1)
    lines = [f" {CYN}{spin}{R} 実行中 {bar(done, total)} {done}/{total}  {counts}  {GRY}{elapsed:.1f}s  残り約 {remaining:.0f}s  ワーカー {WORKERS}{R}"]
    for i in range(WORKERS):
        t = (step * 7 + i * 13) % 9 * 0.1
        lines.append(f"     {GRY}{t:.1f}s{R} {unit(step, i)}")
    return lines


def run_loop(stream_line, unit, counts_of, total):
    drawn = 0
    for step in range(STEPS + 1):
        if FREEZE >= 0 and time.time() - start >= FREEZE:
            time.sleep(3600)
        w((UP + CLR) * drawn)
        drawn = 0
        for line in stream_line(step):
            w(line + "\n")
        if step == STEPS:
            break
        done = step * total // STEPS
        for line in live_area(step, done, total, counts_of(done), unit):
            w(line + "\n")
            drawn += 1
        time.sleep(0.1)


def summary_run():
    w(f"\n {B}912 件{R}  {GRN}905 成功{R}  {RED}{B}2 失敗{R}  {YEL}5 スキップ{R}  {GRY}0 未実行{R}   {GRY}5.1 s  ワーカー 10{R}\n")
    w(f" {GRY}deprecation 3  失敗にしなかった warning と notice 0{R}\n")


def failure_block(name, path, line, exp, act):
    w(f" {RED}{B}✗{R} {B}{name}{R}  {GRY}{path}:{line - 2}{R}\n")
    w(f"   {YEL}assert_same{R}: 2つの値が === で同じではありません\n")
    w(f"   {GRN}- 期待 {exp}{R}\n   {RED}+ 実際 {act}{R}\n\n")
    w(f"   {GRY}at{R} {path}:{line}\n")
    w(f"   {GRY}   {line - 1}{R} {GRY}│{R} {{\n")
    w(f"   {RED}➜  {line}{R} {GRY}│{R}     assert_same({exp}, $invoice->total());\n")
    w(f"   {GRY}   {line + 1}{R} {GRY}│{R} }}\n\n")


if mode.startswith("run"):
    total = 912
    run_loop(lambda s: [], lambda s, i: TESTS[(s * 3 + i * 7) % len(TESTS)],
             lambda d: f"{GRN}{d - min(2, d // 300)} 成功{R}  {RED}{min(2, d // 300)} 失敗{R}", total)
    w("\n")
    if mode == "run-all":
        for i, f in enumerate(FILES):
            bad = i in (14, 40)
            skip = i in (3, 22, 51, 77, 90)
            mark = f"{RED}✗{R}" if bad else f"{GRN}✓{R}"
            extra = f"  {RED}✗ 1{R}" if bad else (f"  {YEL}○ 1{R}" if skip else "")
            w(f" {mark} {f:<44}{GRY}{random.randint(3, 14)} 件{R}{extra}\n")
    else:
        w(f" {RED}✗{R} {FILES[14]:<44}{GRY}8 件{R}  {RED}✗ 1{R}\n")
        w(f" {RED}✗{R} {FILES[40]:<44}{GRY}11 件{R}  {RED}✗ 1{R}\n")
        for i in (3, 22, 51, 77, 90):
            w(f" {GRN}✓{R} {FILES[i]:<44}{GRY}{random.randint(3, 14)} 件{R}  {YEL}○ 1{R}\n")
        w(f" {GRY}他の 113 ファイルは全て成功{R}\n")
    w(f"\n{RED}{B}── 失敗 ─────────────────────────────────────────────────{R}\n\n")
    failure_block("Tests\\Feature\\Billing\\total_includes_tax", FILES[14], 42, 1100, 1000)
    failure_block("Tests\\Unit\\Domain\\Cart\\valid_input_is_saved", FILES[40], 27, 3, 2)
    summary_run()

elif mode in ("mutate", "mutate-code"):
    total = 1240
    MUT = [("survived", "src/Domain/Money.php", 29, "App\\Domain\\Money::isLarge", "$this->amount > 1000", "$this->amount >= 1000",
            "テスト 1 件: Tests\\Unit\\Domain\\Money\\large_amount_is_large"),
           ("no_tests", "src/Billing/Invoice.php", 88, "App\\Billing\\Invoice::roundDown", "$total - $fraction", "$total + $fraction",
            "通るテストが無い"),
           ("survived", "src/Http/Controllers/OrderController.php", 51, "App\\Http\\Controllers\\OrderController::index", "$perPage ?? 20", "$perPage ?? 21",
            "テスト 4 件: Tests\\Feature\\Api\\Orders\\page_is_paginated 他 3 件")]
    shown = {10: 0, 27: 1, 41: 2}
    CTX = [["public function isLarge(): bool", "{", "    return @;", "}", ""],
           ["    $fraction = $total % 100;", "", "    return @;", "}", ""],
           ["    $perPage = $request->integer('per_page');", "", "    return Order::paginate(@);", "}", ""]]
    COLOR = {"survived": RED, "no_tests": YEL}

    def stream(step):
        if step not in shown:
            return []
        st, path, line, fn, orig, repl, tests = MUT[shown[step]]
        c = COLOR[st]
        head = [f" {c}{B}✗ {st}{R}  {B}{path}:{line}{R}  {GRY}{fn}{R}"]
        if mode == "mutate-code":
            ctx = CTX[shown[step]]
            body = [f"   {GRY}   {line - 2}{R} {GRY}│{R} {ctx[0]}",
                    f"   {GRY}   {line - 1}{R} {GRY}│{R} {ctx[1]}",
                    f"   {RED}-  {line}{R} {GRY}│{R} {GRN}{ctx[2].replace('@', orig)}{R}",
                    f"   {RED}+  {line}{R} {GRY}│{R} {RED}{ctx[2].replace('@', repl)}{R}",
                    f"   {GRY}   {line + 1}{R} {GRY}│{R} {ctx[3]}",
                    f"   {GRY}   {line + 2}{R} {GRY}│{R} {ctx[4]}"]
        else:
            body = [f"   {GRN}- {orig}{R}", f"   {RED}+ {repl}{R}"]
        return head + body + [
                f"   {GRY}{tests}{R}",
                f"   {GRY}ID {path}#{fn}#…#1{R}",
                ""]

    def unit(step, i):
        f = ["src/Domain/Money.php:31", "src/Billing/Invoice.php:102", "src/Domain/Order.php:57", "src/Support/Str.php:12",
             "src/Http/Controllers/UserController.php:40"][(step + i) % 5]
        ops = ["> → >=", "+ → -", "true → false", "=== → !==", "return $x → return null"][(step * 2 + i) % 5]
        return f"{f}  {ops}"

    def counts(d):
        s = sum(1 for k in shown if k * total // STEPS <= d)
        return f"{GRN}{d - s} killed{R}  {RED}{sum(1 for k, v in shown.items() if k * total // STEPS <= d and MUT[v][0] == 'survived')} survived{R}"

    run_loop(stream, unit, counts, total)
    w(f"\n {B}mutant 1240 件{R}  {GRN}1201 killed{R}  {RED}{B}2 survived{R}  {GRY}30 accepted  0 excluded_tests  6 load_only{R}  {YEL}1 no_tests{R}\n")
    w(f" {GRY}失敗したテスト 0  2回目に失敗するテスト 0   2 分 14 秒  ワーカー 10{R}\n")
