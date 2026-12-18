"""Builds ../svg/*.svg and ../companions.html from avatars.py.  Usage: python3 src/build.py  (from design/companions)."""
import os, sys
HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
from avatars import AV
from core import css_for, inline_svg, standalone_svg

OUT = os.path.dirname(HERE)
os.makedirs(OUT + "/svg", exist_ok=True)
WALL = {"drift": ("#B9C7D6", "#E7D3C2", "#EDB39B"), "mistral": ("#B4C0CC", "#DFD3C3", "#E0A98C")}


def bg(a):
    c = WALL[a["id"]]
    return f"linear-gradient(165deg,{c[0]} 0%,{c[1]} 55%,{c[2]} 100%)"


for i, a in enumerate(AV, 1):
    open(f"{OUT}/svg/{i:02d}-{a['id']}.svg", "w").write(standalone_svg(a))

css = "\n".join(css_for(a) for a in AV)
cards = floaters = ""
for a in AV:
    pal = "".join(f'<span style="background:{c}"></span>' for c in a["palette"])
    da = " ".join(f'data-{k}="{v}"' for k, v in a["states"].items())
    cards += (f'<article class="card" {da}><button type="button" class="stagebtn" style="--bg:{bg(a)}" aria-label="Step {a["name"]} through its states">'
              f'<div class="win"><div class="d"><b></b><b></b><b></b></div><i style="width:52%"></i><i style="width:88%"></i><i style="width:70%"></i><i style="width:80%"></i><i style="width:44%"></i><i style="width:64%"></i></div>'
              f'<div class="av av-{a["id"]}" data-state="idle">{inline_svg(a)}</div><span class="badge">Idle</span></button>'
              f'<div class="meta"><h3>{a["name"]}</h3><p class="role">{a["role"]}</p><p>{a["blurb"]}</p><p class="note"></p><div class="pal" aria-label="Palette">{pal}</div></div></article>')
    floaters += (f'<button type="button" class="fb" aria-label="Make {a["name"]} speak"><span class="tip">{a["name"]}</span>'
                 f'<div class="fa av-{a["id"]}" data-state="idle" style="width:100%;height:100%">{inline_svg(a)}</div></button>')
toks = [("#FFF4DC", "Cream"), ("#EDA03A", "Amber"), ("#E0792C", "Pumpkin"), ("#C2512A", "Russet"), ("#A13224", "Maple"), ("#6B1F2B", "Burgundy"),
        ("#78853C", "Moss"), ("#5B3A26", "Bark"), ("#5E7385", "Dusk"), ("#2E1D17", "Ink")]
tk = "".join(f'<div class="tk"><span style="background:{c}"></span>{n} {c}</div>' for c, n in toks)
html = (open(HERE + "/gallery_tpl.html").read().replace("%%CSS%%", css).replace("%%CARDS%%", cards)
        .replace("%%FLOATERS%%", floaters).replace("%%TOKENS%%", tk))
open(OUT + "/companions.html", "w").write(html)
print("wrote", len(AV), "svg files and companions.html in", OUT)
