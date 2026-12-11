"""Replay captured terminal output and compare two screens cell by cell.

usage:
  vt.py dump <raw> <cols> <rows> <out.txt>
  vt.py diff <sample.raw> <product.raw> <cols> <rows> <out.txt>

A raw file is the bytes a program wrote to its terminal. Only the control
sequences the samples and ptest use are understood: CR, LF (treated as CR LF,
like a tty with onlcr), BS, TAB, CSI A/B/C/D/G/H/J/K/m and ?7h/?7l. Each cell
keeps its character, foreground colour, and bold.
"""
import sys
import unicodedata

NAMES = {None: "既定", 30: "黒", 31: "赤", 32: "緑", 33: "黄", 34: "青", 35: "マゼンタ", 36: "シアン", 37: "白",
         90: "灰", 91: "明るい赤", 92: "明るい緑", 93: "明るい黄", 94: "明るい青", 95: "明るいマゼンタ",
         96: "明るいシアン", 97: "明るい白"}


def width(ch):
    if unicodedata.combining(ch):
        return 0
    return 2 if unicodedata.east_asian_width(ch) in ("W", "F") else 1


class Screen:
    def __init__(self, cols, rows):
        self.cols, self.rows = cols, rows
        self.grid = [self.blank() for _ in range(rows)]
        self.x = self.y = 0
        self.fg, self.bold = None, False
        self.wrap = True

    def blank(self):
        return [(" ", None, False) for _ in range(self.cols)]

    def newline(self):
        self.x = 0
        self.y += 1
        if self.y >= self.rows:
            self.grid.pop(0)
            self.grid.append(self.blank())
            self.y = self.rows - 1

    def put(self, ch):
        w = width(ch)
        if w == 0:
            return
        if self.x + w > self.cols:
            if self.wrap:
                self.newline()
            else:
                self.x = self.cols - w
        self.grid[self.y][self.x] = (ch, self.fg, self.bold)
        if w == 2:
            self.grid[self.y][self.x + 1] = ("", self.fg, self.bold)
        self.x += w

    def sgr(self, params):
        params = params or [0]
        i = 0
        while i < len(params):
            p = params[i]
            if p == 0:
                self.fg, self.bold = None, False
            elif p == 1:
                self.bold = True
            elif p == 22:
                self.bold = False
            elif 30 <= p <= 37 or 90 <= p <= 97:
                self.fg = p
            elif p == 39:
                self.fg = None
            elif p in (38, 48):
                i += 2 if params[i + 1:i + 2] == [5] else 4
            i += 1

    def csi(self, private, params, final):
        n = params[0] if params and params[0] else 1
        if private == "?":
            if 7 in params:
                self.wrap = final == "h"
            return
        if final == "A":
            self.y = max(0, self.y - n)
        elif final == "B":
            self.y = min(self.rows - 1, self.y + n)
        elif final == "C":
            self.x = min(self.cols - 1, self.x + n)
        elif final == "D":
            self.x = max(0, self.x - n)
        elif final == "G":
            self.x = min(self.cols - 1, n - 1)
        elif final == "H":
            self.y = min(self.rows - 1, (params[0] if params and params[0] else 1) - 1)
            self.x = min(self.cols - 1, (params[1] if len(params) > 1 and params[1] else 1) - 1)
        elif final == "J":
            mode = params[0] if params else 0
            if mode == 2:
                self.grid = [self.blank() for _ in range(self.rows)]
            else:
                self.grid[self.y][self.x:] = self.blank()[self.x:]
                for y in range(self.y + 1, self.rows):
                    self.grid[y] = self.blank()
        elif final == "K":
            mode = params[0] if params else 0
            if mode == 2:
                self.grid[self.y] = self.blank()
            else:
                self.grid[self.y][self.x:] = self.blank()[self.x:]
        elif final == "m":
            self.sgr(params)

    def feed(self, text):
        i = 0
        while i < len(text):
            ch = text[i]
            if ch == "\x1b" and text[i + 1:i + 2] == "[":
                j = i + 2
                private = ""
                if j < len(text) and text[j] in "?>":
                    private = text[j]
                    j += 1
                start = j
                while j < len(text) and (text[j].isdigit() or text[j] == ";"):
                    j += 1
                if j >= len(text):
                    break
                params = [int(p) if p else 0 for p in text[start:j].split(";")] if j > start else []
                self.csi(private, params, text[j])
                i = j + 1
                continue
            if ch == "\r":
                self.x = 0
            elif ch == "\n":
                self.newline()
            elif ch == "\b":
                self.x = max(0, self.x - 1)
            elif ch == "\t":
                self.x = min(self.cols - 1, (self.x // 8 + 1) * 8)
            elif ch >= " ":
                self.put(ch)
            i += 1


def load(path, cols, rows):
    screen = Screen(cols, rows)
    with open(path, "rb") as f:
        data = f.read()
    # A log written by `script -O` has a header line and a footer that the terminal never showed
    if data.startswith(b"Script started"):
        data = data.split(b"\n", 1)[1] if b"\n" in data else b""
        footer = data.rfind(b"\nScript done")
        if footer >= 0:
            data = data[:footer]
    screen.feed(data.decode("utf-8", "replace"))
    return screen


def attr(fg, bold):
    return NAMES.get(fg, str(fg)) + (" 太字" if bold else "")


def dump(screen):
    """Each row as its text, then the runs of colour and emphasis in it."""
    out = []
    for y, row in enumerate(screen.grid):
        text = "".join(c for c, _, _ in row).rstrip()
        out.append(f"{y + 1:3} |{text}")
        runs, start = [], 0
        for x in range(1, screen.cols + 1):
            if x == screen.cols or row[x][1:] != row[start][1:]:
                if row[start][1:] != (None, False) and "".join(c for c, _, _ in row[start:x]).strip():
                    runs.append(f"{start + 1}-{x} {attr(*row[start][1:])}")
                start = x
        if runs:
            out.append("    " + "、".join(runs))
    return "\n".join(out) + "\n"


def diff(sample, product):
    """Runs of differing cells, each with both sides' characters, colour, and emphasis."""
    out = []
    count = 0
    for y in range(sample.rows):
        a, b = sample.grid[y], product.grid[y]
        x = 0
        while x < sample.cols:
            if a[x] == b[x]:
                x += 1
                continue
            start = x
            key = (a[x][1:], b[x][1:])
            while x < sample.cols and a[x] != b[x] and (a[x][1:], b[x][1:]) == key:
                x += 1
            count += x - start
            sa = "".join(c for c, _, _ in a[start:x])
            sb = "".join(c for c, _, _ in b[start:x])
            out.append(f"行 {y + 1} 列 {start + 1}-{x}: 見本 \"{sa}\" {attr(*key[0])} / 実物 \"{sb}\" {attr(*key[1])}")
    head = f"違うセル {count} 個(全 {sample.cols * sample.rows} 個)\n"
    return head + "\n".join(out) + "\n"


def main():
    if sys.argv[1] == "dump":
        _, _, raw, cols, rows, out = sys.argv
        text = dump(load(raw, int(cols), int(rows)))
    else:
        _, _, a, b, cols, rows, out = sys.argv
        text = diff(load(a, int(cols), int(rows)), load(b, int(cols), int(rows)))
    with open(out, "w", encoding="utf-8") as f:
        f.write(text)


if __name__ == "__main__":
    main()
