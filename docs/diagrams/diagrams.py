"""Draws the README diagrams (diagram-design layout rules) in light and dark.

Run: python docs/diagrams/diagrams.py <out-dir>  -> writes <slug>[-dark].html there.
Then export each with the diagram-design skill's scripts/export_png.py at scale 2
into docs/diagrams/. Colours follow src/styles/tokens.css; paper matches GitHub's page.
"""

import pathlib
import sys

SKINS = {
    "": dict(paper="#ffffff", ink="#1b1f3b", muted="#5a5f7d", soft="#6b7090",
             accent="#5562e8", tint="#eef0fd", rule="rgba(27,31,59,0.14)", wash="#f7f8ff"),
    "-dark": dict(paper="#0d1117", ink="#eef0ff", muted="#a3a8cc", soft="#9499bd",
                  accent="#8b95ff", tint="#1c2040", rule="rgba(238,240,255,0.16)", wash="#141a26"),
}
SANS = "'Plus Jakarta Sans', system-ui, sans-serif"
MONO = "'Geist Mono', ui-monospace, monospace"


def node(c, x, y, w, h, tag, name, sub, focal=False):
    stroke = c["accent"] if focal else c["ink"]
    fill = c["tint"] if focal else c["paper"]
    cx = x + w // 2
    tw = len(tag) * 6 + 12
    return f"""
  <rect x="{x}" y="{y}" width="{w}" height="{h}" rx="6" fill="{c['paper']}"/>
  <rect x="{x}" y="{y}" width="{w}" height="{h}" rx="6" fill="{fill}" stroke="{stroke}" stroke-width="{1.4 if focal else 1}"/>
  <rect x="{x + 8}" y="{y + 8}" width="{tw}" height="13" rx="2" fill="none" stroke="{stroke}" stroke-opacity="0.45" stroke-width="0.8"/>
  <text x="{x + 8 + tw / 2}" y="{y + 17.5}" fill="{stroke}" font-size="7.5" font-family="{MONO}" text-anchor="middle" letter-spacing="0.08em">{tag}</text>
  <text x="{cx}" y="{y + h // 2 + 6}" fill="{c['ink']}" font-size="15" font-weight="600" font-family="{SANS}" text-anchor="middle">{name}</text>
  <text x="{cx}" y="{y + h // 2 + 23}" fill="{c['muted']}" font-size="10" font-family="{MONO}" text-anchor="middle">{sub}</text>"""


def label(c, x, y, text, anchor="middle"):
    w = len(text) * 6.2 + 10
    rx = {"middle": x - w / 2, "end": x - w, "start": x}[anchor]
    tx = {"middle": x, "end": x - 5, "start": x + 5}[anchor]
    return f"""
  <rect x="{rx}" y="{y - 10}" width="{w}" height="14" rx="2" fill="{c['paper']}"/>
  <text x="{tx}" y="{y}" fill="{c['soft']}" font-size="9" font-family="{MONO}" text-anchor="{anchor}" letter-spacing="0.06em">{text}</text>"""


def routes(c):
    """How a send travels: direct, through the relay, or held by your desktop."""
    a, m = c["accent"], c["muted"]
    dash = f'fill="none" stroke="{m}" stroke-width="1.2" stroke-dasharray="5,4" marker-end="url(#arrow)"'
    body = f"""
  <line x1="236" y1="200" x2="720" y2="200" stroke="{a}" stroke-width="2" marker-end="url(#arrow-accent)"/>
  <path d="M236,186 H316 Q324,186 324,178 V84 Q324,76 332,76 H380" {dash}/>
  <path d="M580,76 H628 Q636,76 636,84 V178 Q636,186 644,186 H720" {dash}/>
  <path d="M236,214 H316 Q324,214 324,222 V316 Q324,324 332,324 H380" {dash}/>
  <path d="M580,324 H628 Q636,324 636,316 V222 Q636,214 644,214 H720" {dash}/>
  {label(c, 480, 184, "DIRECT")}
  {label(c, 314, 136, "IF BLOCKED", "end")}
  {label(c, 314, 272, "IF OFFLINE", "end")}
  {node(c, 40, 168, 196, 64, "YOU", "Your device", "encrypts · QUIC, TLS 1.3", focal=True)}
  {node(c, 724, 168, 196, 64, "THEM", "Their device", "checks every byte")}
  {node(c, 380, 44, 200, 64, "RELAY", "n0's relay", "passes on sealed data")}
  {node(c, 380, 292, 200, 64, "HOLDER", "Your desktop", "keeps it until they're on")}
  <line x1="40" y1="388" x2="920" y2="388" stroke="{c['rule']}" stroke-width="0.8"/>
  <line x1="40" y1="412" x2="76" y2="412" stroke="{a}" stroke-width="2"/>
  <text x="86" y="415.5" fill="{c['muted']}" font-size="10" font-family="{MONO}">the usual route: device to device</text>
  <line x1="380" y1="412" x2="416" y2="412" stroke="{m}" stroke-width="1.2" stroke-dasharray="5,4"/>
  <text x="426" y="415.5" fill="{c['muted']}" font-size="10" font-family="{MONO}">fallbacks: neither can read the files</text>"""
    return (960, 432, "How a send travels",
            "A send goes straight from your device to theirs; if a network blocks that it passes "
            "through a relay, and if they are offline your desktop holds it sealed until they return.", body)


def layers(c):
    """Inside Waft: five layers from the screens down to the protocols."""
    rows = [
        ("SCREENS", "React interface", "src/routes · src/components", False),
        ("BRIDGE", "WaftClient", "src/core · generated bindings.ts", False),
        ("SHELL", "Tauri app · browser · holder", "src-tauri · waft-web · waft-holder", False),
        ("CORE", "waft-core", "transfer · seal · my_devices · net", True),
        ("CARRIERS", "iroh · LocalSend · Wormhole", "transfer/carrier", False),
    ]
    x, w, h, top = 120, 800, 64, 24
    out = [f'<rect x="{x}" y="{top}" width="{w}" height="{h * len(rows)}" rx="6" fill="{c["paper"]}" stroke="{c["ink"]}" stroke-width="1"/>']
    for i, (tag, name, sub, focal) in enumerate(rows):
        y = top + i * h
        if focal:
            out.append(f'<rect x="{x}" y="{y}" width="{w}" height="{h}" fill="{c["tint"]}" stroke="{c["accent"]}" stroke-width="1.4"/>')
        elif i:
            out.append(f'<line x1="{x}" y1="{y}" x2="{x + w}" y2="{y}" stroke="{c["rule"]}" stroke-width="1"/>')
        col = c["accent"] if focal else c["soft"]
        out.append(f'<text x="{x + 24}" y="{y + 36}" fill="{col}" font-size="9" font-family="{MONO}" letter-spacing="0.14em">{tag}</text>')
        out.append(f'<text x="{x + 136}" y="{y + 38}" fill="{c["ink"]}" font-size="15" font-weight="600" font-family="{SANS}">{name}</text>')
        out.append(f'<text x="{x + w - 24}" y="{y + 37}" fill="{c["muted"]}" font-size="10" font-family="{MONO}" text-anchor="end">{sub}</text>')
    bottom = top + h * len(rows)
    out.append(f'<line x1="72" y1="{top + 16}" x2="72" y2="{bottom - 16}" stroke="{c["muted"]}" stroke-width="1.2" marker-end="url(#arrow)"/>')
    out.append(f'<text x="60" y="{top + 12}" fill="{c["soft"]}" font-size="9" font-family="{MONO}" letter-spacing="0.14em" text-anchor="middle">CALLS</text>')
    return (960, bottom + 24, "Inside Waft",
            "Waft's screens talk only to WaftClient, which reaches one Rust core through the Tauri app, "
            "the browser build or the headless holder; the core sends over iroh, LocalSend or Magic Wormhole.",
            "\n  ".join(out))


def page(slug, c, spec):
    w, h, title, desc, body = spec
    return f"""<!DOCTYPE html>
<html lang="en"><head><meta charset="UTF-8"><meta name="viewport" content="width=device-width, initial-scale=1.0">
<title>{title}</title>
<link href="https://fonts.googleapis.com/css2?family=Plus+Jakarta+Sans:wght@400;600&family=Geist+Mono:wght@400&display=swap" rel="stylesheet">
<style>*{{box-sizing:border-box;margin:0;padding:0}}body{{background:{c['paper']};padding:2rem}}
.diagram-container{{width:100%;overflow-x:auto}}svg{{width:100%;min-width:{w}px;display:block}}</style>
</head><body><div class="diagram-container">
<svg viewBox="0 0 {w} {h}" xmlns="http://www.w3.org/2000/svg" role="img" aria-labelledby="{slug}-title {slug}-desc">
  <title id="{slug}-title">{title}</title>
  <desc id="{slug}-desc">{desc}</desc>
  <defs>
    <marker id="arrow" markerWidth="8" markerHeight="6" refX="7" refY="3" orient="auto"><polygon points="0 0, 8 3, 0 6" fill="{c['muted']}"/></marker>
    <marker id="arrow-accent" markerWidth="8" markerHeight="6" refX="7" refY="3" orient="auto"><polygon points="0 0, 8 3, 0 6" fill="{c['accent']}"/></marker>
    <marker id="arrow-link" markerWidth="8" markerHeight="6" refX="7" refY="3" orient="auto"><polygon points="0 0, 8 3, 0 6" fill="{c['accent']}"/></marker>
  </defs>
  <rect width="100%" height="100%" fill="{c['paper']}"/>
  {body}
</svg></div></body></html>
"""


if __name__ == "__main__":
    out = pathlib.Path(sys.argv[1])
    out.mkdir(parents=True, exist_ok=True)
    for name, draw in (("send-routes", routes), ("inside-waft", layers)):
        for suffix, skin in SKINS.items():
            slug = name + suffix
            (out / f"{slug}.html").write_text(page(slug, skin, draw(skin)), encoding="utf-8")
