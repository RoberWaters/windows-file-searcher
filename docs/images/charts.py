"""Draws the charts of docs/benchmarks.md, for light and dark pages.

    python docs/images/charts.py
"""

from pathlib import Path

HERE = Path(__file__).parent
FONT = "-apple-system,'Segoe UI',Helvetica,Arial,sans-serif"
LIGHT = dict(name="light", surface="#ffffff", text="#191919", soft="#666666",
             grid="#e6e6e6", one="#257de0", two="#f47230", rest="#b4b4b4")
DARK = dict(name="dark", surface="#191919", text="#efefef", soft="#9c9c9c",
            grid="#333333", one="#338ced", two="#e76624", rest="#6e6e6e")


class Svg:
    def __init__(self, t, w, h, label):
        self.t, self.w, self.h = t, w, h
        self.out = [f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {w} {h}" width="{w}" '
                    f'height="{h}" role="img" aria-label="{label}" font-family="{FONT}">',
                    f'<rect width="{w}" height="{h}" rx="12" fill="{t["surface"]}"/>']

    def text(self, x, y, s, size=13, ink="soft", weight=400, anchor="start"):
        self.out.append(f'<text x="{x:.1f}" y="{y:.1f}" font-size="{size}" font-weight="{weight}" '
                        f'text-anchor="{anchor}" fill="{self.t[ink]}">{s}</text>')

    def bar(self, x, y, w, h, ink):
        """Square at the baseline and rounded at the end of the value."""
        w = max(w, 2)
        r = min(4, w)
        self.out.append(f'<path fill="{self.t[ink]}" d="M{x:.1f} {y}h{w - r:.1f}q{r} 0 {r} {r}'
                        f'v{h - 2 * r}q0 {r} -{r} {r}h-{w - r:.1f}z"/>')

    def line(self, x1, y1, x2, y2, ink="grid", width=1, dash=""):
        d = f' stroke-dasharray="{dash}"' if dash else ""
        self.out.append(f'<line x1="{x1:.1f}" y1="{y1:.1f}" x2="{x2:.1f}" y2="{y2:.1f}" '
                        f'stroke="{self.t[ink]}" stroke-width="{width}"{d}/>')

    def curve(self, points, ink):
        path = " ".join(f"{x:.1f},{y:.1f}" for x, y in points)
        self.out.append(f'<polyline points="{path}" fill="none" stroke="{self.t[ink]}" '
                        'stroke-width="2" stroke-linejoin="round" stroke-linecap="round"/>')
        for x, y in points:
            self.out.append(f'<circle cx="{x:.1f}" cy="{y:.1f}" r="4.5" fill="{self.t[ink]}" '
                            f'stroke="{self.t["surface"]}" stroke-width="2"/>')

    def save(self, name):
        file = HERE / f"{name}-{self.t['name']}.svg"
        file.write_text("\n".join(self.out + ["</svg>", ""]), encoding="utf-8", newline="\n")


def versus(t):
    """Two panels with their own scale: one shared scale would hide the first."""
    s = Svg(t, 760, 246, "Time per key of Buscador and of the Windows Search index")
    s.text(28, 38, "Time to search after each key", 17, "text", 600)
    s.text(28, 60, "Shorter is better. Each panel has its own scale.")
    for i, (title, ours, theirs) in enumerate(VERSUS):
        x = 28 + 368 * i
        s.text(x, 100, title, 13, "text", 600)
        for j, (who, v, ink) in enumerate([("Buscador", ours, "one"),
                                           ("Windows Search index", theirs, "rest")]):
            y = 128 + 62 * j
            s.text(x, y, who)
            w = 252 * v / theirs
            s.bar(x, y + 9, w, 22, ink)
            s.text(x + max(w, 2) + 9, y + 25, f"{v:.1f} ms" if v < 100 else f"{v} ms", 14, "text", 600)
    s.save("versus")


def scale(t):
    s = Svg(t, 760, 400, "Search time according to the number of files")
    s.text(28, 38, "Search time as the number of files grows", 17, "text", 600)
    s.text(28, 60, "Milliseconds per key, in the engine")
    left, right, top, bottom = 62, 612, 88, 346
    x = lambda n: left + (right - left) * n / 4
    y = lambda ms: bottom - (bottom - top) * ms / 30
    for ms in (0, 10, 20, 30):
        if ms != 10:
            s.line(left, y(ms), right, y(ms))
        s.text(left - 10, y(ms) + 4, ms, 12, anchor="end")
    for n in range(5):
        s.text(x(n), bottom + 22, f"{n} M" if n else "0", 12, anchor="middle")
    s.text((left + right) / 2, bottom + 42, "Files and folders", 12, anchor="middle")
    s.line(left, y(10), right, y(10), "soft", 1.5, "6 4")
    s.text(right + 12, y(10) + 4, "Goal: 10 ms")
    for column, ink, name, shift in ((2, "two", "Slowest 1 %", 4), (1, "one", "Typical", 4)):
        s.curve([(x(row[0]), y(row[column])) for row in SCALE], ink)
        end = SCALE[-1]
        s.text(x(end[0]) + 12, y(end[column]) + shift, f"{name}: {end[column]:.1f} ms", 13, "text", 600)
    s.save("scale")


# p50 and p99 of docs/benchmarks.md.
VERSUS = [("Typical key (p50)", 3.0, 30.6), ("Slowest 1 % (p99)", 8.4, 543)]
# Millions of entries, p50, p99.
SCALE = [(0.1, 0.39, 1.21), (0.25, 0.58, 1.91), (0.5, 0.92, 3.02),
         (1, 1.89, 6.91), (2, 3.87, 14.04), (4, 7.48, 28.05)]

for theme in (LIGHT, DARK):
    versus(theme)
    scale(theme)
