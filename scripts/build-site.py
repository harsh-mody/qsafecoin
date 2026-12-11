#!/usr/bin/env python3
"""Build the static project site: wraps each fragment in site/pages/*.html with the shared layout
and writes the result to docs/ (served by GitHub Pages). Pure standard library.

Usage: python3 scripts/build-site.py
Placeholders available in fragments: {{VERSION}} (from Cargo.toml) and {{SEEDS}} (from network/seeds.txt).
"""
import html
import pathlib
import re

ROOT = pathlib.Path(__file__).resolve().parent.parent
SITE = "https://harsh-mody.github.io/qsafecoin"
REPO = "https://github.com/harsh-mody/qsafecoin"
NAV = [("download", "Download"), ("get-started", "Get started"), ("wallet", "Wallet"), ("mining", "Mining"),
       ("network", "Network"), ("developers", "Developers"), ("faq", "FAQ"), ("whitepaper", "White paper")]

LAYOUT = """<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>{title}</title>
<meta name="description" content="{desc}">
<link rel="canonical" href="{canonical}">
<meta property="og:title" content="{title}">
<meta property="og:description" content="{desc}">
<meta property="og:type" content="website">
<meta property="og:image" content="{site}/assets/ui.png">
<link rel="stylesheet" href="assets/site.css">
</head>
<body>
<header class="site"><div class="wrap">
  <a class="brand" href="index.html">QSafe<span>Coin</span></a>
  <nav>{nav}<a href="{repo}">GitHub</a></nav>
</div></header>
<main><div class="wrap">
{body}
</div></main>
<footer class="site"><div class="wrap">
  <div class="cols">
    <div><b>QSafe Coin</b><br>Open-source, quantum-resistant peer-to-peer money.<br>MIT licensed &middot; v{version}</div>
    <div><a href="download.html">Download</a><br><a href="get-started.html">Get started</a><br><a href="faq.html">FAQ</a></div>
    <div><a href="whitepaper.html">White paper</a><br><a href="developers.html">Developers</a><br><a href="{repo}">Source code</a></div>
    <div><a href="{repo}/releases">Releases</a><br><a href="{repo}/issues">Report an issue</a><br><a href="https://bitcoin.org/bitcoin.pdf">Bitcoin white paper</a></div>
  </div>
  <p style="margin-top:22px">Experimental research software. Not audited. Not an investment, and not for storing real value.</p>
</div></footer>
<script src="assets/site.js"></script>
</body>
</html>
"""


def read_version():
    m = re.search(r'^version\s*=\s*"([^"]+)"', (ROOT / "Cargo.toml").read_text(), re.M)
    return m.group(1) if m else "0.0.0"


def read_seeds():
    lines = [l.strip() for l in (ROOT / "network/seeds.txt").read_text().splitlines()]
    seeds = [l for l in lines if l and not l.startswith("#")]
    if not seeds:
        return ('<div class="warn"><b>No public seed node is listed in this release yet.</b> '
                '<code>qsafecoin start</code> still works: it mines on its own chain and joins any network as soon as you give it a seed '
                '(<code>--seed HOST:PORT</code>). Running a seed takes about two minutes: <a href="run-a-seed.html">see how</a>.</div>')
    rows = "".join(f"<tr><td><code>{html.escape(s)}</code></td></tr>" for s in seeds)
    return f'<table><tr><th>Seed nodes built into this release</th></tr>{rows}</table>'


def main():
    version, seeds = read_version(), read_seeds()
    count = 0
    for frag in sorted((ROOT / "site/pages").glob("*.html")):
        text = frag.read_text()
        meta = re.match(r"<!--\s*title:\s*(.*?)\s*\|\s*desc:\s*(.*?)\s*-->\n", text, re.S)
        if not meta:
            raise SystemExit(f"{frag.name}: missing '<!-- title: ... | desc: ... -->' first line")
        title, desc = meta.group(1), meta.group(2)
        body = text[meta.end():].replace("{{VERSION}}", version).replace("{{SEEDS}}", seeds)
        slug = frag.stem
        nav = "".join(
            f'<a href="{s}.html"{" aria-current=\"page\"" if s == slug else ""}>{n}</a>' for s, n in NAV)
        out = LAYOUT.format(title=html.escape(title), desc=html.escape(desc), canonical=f"{SITE}/{'' if slug == 'index' else slug + '.html'}",
                            site=SITE, repo=REPO, nav=nav, body=body, version=version)
        (ROOT / "docs" / f"{slug}.html").write_text(out)
        count += 1
    print(f"built {count} pages into docs/")


if __name__ == "__main__":
    main()
