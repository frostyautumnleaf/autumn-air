#!/usr/bin/env python3
"""Autumn Air agent cursors: one character cursor (Leaflet) and one classic arrow (Pumpkin), five states each.

The agent cursor is only a picture (it is never the system pointer), so it can look like anything.
Every design is drawn in a 64x64 box with the tip at HOT = (16, 16). Output:

  svg/NN-id.svg             one animated SVG (CSS), state chosen with data-state
  svg/static/NN-id-STATE.svg one still per state, no CSS, for native renderers (resvg etc.)
  cursors.json              id, name, hotspot, accent colour, states
  cursors.html              gallery + a scripted click/drag demo

Run:  python3 src/build.py
"""
import json, math, os, textwrap

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
HOT = (16, 16)
STATES = ["idle", "hover", "press", "drag", "think"]

# state -> (scale about the tip, rotation in degrees about the tip)
TWEAK = {"idle": (1.0, 0), "hover": (1.1, 0), "press": (0.86, 0), "drag": (0.96, 7), "think": (1.0, 0)}


def lead(scale=1.1, rot=-38):
    """Place art drawn with its tip at local (0,0), axis pointing down, onto the cursor tip."""
    return f"translate({HOT[0]} {HOT[1]}) rotate({rot}) scale({scale})"


def shape(d, fill, stroke, sw=1.7, halo=4.6, extra=""):
    """A path with a pale halo underneath so it reads on dark and on light backgrounds."""
    return (
        f'<path d="{d}" fill="none" stroke="#fff" stroke-opacity=".92" stroke-width="{halo}" stroke-linejoin="round"/>'
        f'<path d="{d}" fill="{fill}" stroke="{stroke}" stroke-width="{sw}" stroke-linejoin="round" {extra}/>'
    )


def grad(gid, stops, x1=0, y1=0, x2=0, y2=1):
    s = "".join(f'<stop offset="{o}" stop-color="{c}"/>' for o, c in stops)
    return f'<linearGradient id="{gid}" x1="{x1}" y1="{y1}" x2="{x2}" y2="{y2}">{s}</linearGradient>'


CURSORS = []


def add(id, name, blurb, accent, defs, body, press_fx=None, drag_fx=None, group="character"):
    CURSORS.append(dict(id=id, name=name, blurb=blurb, accent=accent, defs=defs, body=body, press_fx=press_fx, drag_fx=drag_fx, group=group))


# 1 ------------------------------------------------------------------ Leaflet
def leaflet():
    p = "lf"
    leaf = "M0 0 C6 6 10.5 14 9 22 C8 27 4 30 0 31 C-4 30 -8 27 -9 22 C-10.5 14 -6 6 0 0Z"
    veins = "M0 11 L-5.5 7.5 M0 11 L5.5 7.5 M0 18 L-7 13.5 M0 18 L7 13.5 M0 24 L-5.5 21 M0 24 L5.5 21"
    body = (
        f'<g transform="{lead(1.1)}">'
        f'<path d="M0 30 L1.2 41" stroke="#fff" stroke-opacity=".92" stroke-width="5" stroke-linecap="round" fill="none"/>'
        f'<path d="M0 30 L1.2 41" stroke="#5b2a10" stroke-width="2.2" stroke-linecap="round" fill="none"/>'
        + shape(leaf, f"url(#{p}g)", "#5b2a10")
        + f'<path d="M0 2 L0 30" stroke="#8a3a12" stroke-width="1.3" stroke-linecap="round" fill="none"/>'
        f'<path d="{veins}" stroke="#a24a17" stroke-width="1" stroke-linecap="round" fill="none" opacity=".8"/>'
        f'<path d="M-2.2 6 C-5 12 -6 17 -5 21" stroke="#fff" stroke-opacity=".5" stroke-width="1.4" stroke-linecap="round" fill="none"/>'
        "</g>"
    )
    defs = grad(p + "g", [(0, "#ffd36a"), (0.55, "#ee9330"), (1, "#c4501a")])
    add("leaflet", "Leaflet", "A single aspen leaf. The leaf tip is the tip of the cursor.", "#e8892b", defs, body)


# 2 ------------------------------------------------------------------ Pumpkin, a classic arrow
# Plain, normal-looking pointers: the usual arrow shape, flat colour, dark edge, pale halo.
# Only the palette is autumn. For people who want a cursor that looks like a cursor.
# (Ember, Chestnut, Moss and Harvest were drafted in the same shape and dropped.)
CLASSIC_ARROW = "M16 16 L16 50.2 L24.6 43 L30.4 56 L36.7 53.4 L30.9 40.8 L42.1 40.8Z"
CLASSIC = [
    # id, name, fill, edge, accent (hover ring, press dot, ripple), blurb
    ("pumpkin", "Pumpkin", "#ec8a2c", "#4a2208", "#e8892b", "Warm orange with a dark brown edge."),
]


def classic():
    for cid, name, fill, edge, accent, blurb in CLASSIC:
        body = shape(CLASSIC_ARROW, fill, edge, sw=2.2, halo=5.6)
        add(cid, name, blurb, accent, "", body, group="classic")


leaflet(); classic()


# ---------------------------------------------------------------- effects shared by all designs
def fx_hover(c):
    a = c["accent"]
    return (f'<circle cx="{HOT[0]}" cy="{HOT[1]}" r="10.5" fill="none" stroke="{a}" stroke-width="2" opacity=".85"/>'
            f'<circle cx="{HOT[0]}" cy="{HOT[1]}" r="5" fill="{a}" opacity=".28"/>')


def fx_press(c):
    if c["press_fx"]:
        return c["press_fx"]
    return f'<circle cx="{HOT[0]}" cy="{HOT[1]}" r="3.4" fill="{c["accent"]}"/><circle cx="{HOT[0]}" cy="{HOT[1]}" r="3.4" fill="none" stroke="#fff" stroke-opacity=".9" stroke-width="1"/>'


def fx_drag(c):
    if c["drag_fx"]:
        return c["drag_fx"]
    a = c["accent"]
    return "".join(f'<path d="{d}" stroke="{a}" stroke-width="2.2" stroke-linecap="round" fill="none" opacity="{o}"/>' for d, o in [("M40 40 L52 52", .7), ("M33 47 L42 58", .5), ("M46 33 L57 44", .5)])


def dots(c, angle0=0):
    a = c["accent"]
    out = ""
    for k in range(3):
        t = math.radians(angle0 + 120 * k)
        out += f'<circle cx="{HOT[0] + 11 * math.cos(t):.1f}" cy="{HOT[1] + 11 * math.sin(t):.1f}" r="2.1" fill="{a}" stroke="#fff" stroke-opacity=".9" stroke-width=".8" opacity="{1 - 0.28 * k}"/>'
    return out


def tweak_attr(state):
    s, r = TWEAK[state]
    return f'transform="translate({HOT[0]} {HOT[1]}) rotate({r}) scale({s}) translate({-HOT[0]} {-HOT[1]})"'


NS = 'xmlns="http://www.w3.org/2000/svg"'


def static_svg(c, state):
    parts = [f'<svg {NS} viewBox="0 0 64 64" width="64" height="64" class="cur cur-{c["id"]}" data-state="{state}" role="img" aria-label="{c["name"]} cursor, {state}">', f"<defs>{c['defs']}</defs>"]
    if state == "hover":
        parts.append(fx_hover(c))
    if state == "drag":
        parts.append(fx_drag(c))
    if state == "think":
        parts.append(dots(c))
    parts.append(f"<g {tweak_attr(state)}>{c['body']}</g>")
    if state == "press":
        parts.append(fx_press(c))
    parts.append("</svg>")
    return "".join(parts)


def animated_css(c):
    k = f".cur-{c['id']}"
    hx, hy = HOT
    o = f"transform-box:view-box;transform-origin:{hx}px {hy}px"
    ts = {s: f"scale({TWEAK[s][0]}) rotate({TWEAK[s][1]}deg)" for s in STATES}
    return textwrap.dedent(f"""
    {k} .body{{{o};transition:transform .28s cubic-bezier(.3,.7,.3,1)}}
    {k}[data-state=idle] .body{{animation:{c['id']}-sway 3.6s ease-in-out infinite}}
    {k}[data-state=hover] .body{{transform:{ts['hover']}}}
    {k}[data-state=press] .body{{transform:{ts['press']}}}
    {k}[data-state=drag] .body{{transform:{ts['drag']}}}
    {k}[data-state=think] .body{{animation:{c['id']}-sway 1.5s ease-in-out infinite}}
    {k} .fx{{opacity:0;transition:opacity .2s}}
    {k}[data-state=hover] .fx-hover,{k}[data-state=press] .fx-press,{k}[data-state=drag] .fx-drag,{k}[data-state=think] .fx-think{{opacity:1}}
    {k}[data-state=hover] .fx-hover{{animation:{c['id']}-pulse 1.4s ease-in-out infinite}}
    {k} .orbit{{{o};animation:{c['id']}-orbit 1.3s linear infinite}}
    {k}[data-state=drag] .fx-drag{{animation:{c['id']}-streak .5s linear infinite}}
    @keyframes {c['id']}-sway{{0%,100%{{transform:rotate(-2.6deg)}}50%{{transform:rotate(2.6deg)}}}}
    @keyframes {c['id']}-pulse{{0%,100%{{opacity:1}}50%{{opacity:.45}}}}
    @keyframes {c['id']}-orbit{{to{{transform:rotate(360deg)}}}}
    @keyframes {c['id']}-streak{{0%{{transform:translate(0,0);opacity:1}}100%{{transform:translate(5px,5px);opacity:.2}}}}
    @media (prefers-reduced-motion:reduce){{{k} *{{animation:none!important;transition:none!important}}}}
    """).strip()


def animated_svg(c, state="idle"):
    return (f'<svg {NS} viewBox="0 0 64 64" width="64" height="64" class="cur cur-{c["id"]}" data-state="{state}" role="img" aria-label="{c["name"]}, an Autumn Air agent cursor">'
            f"<style>{animated_css(c)}</style><defs>{c['defs']}</defs>"
            f'<g class="fx fx-hover">{fx_hover(c)}</g>'
            f'<g class="fx fx-drag">{fx_drag(c)}</g>'
            f'<g class="fx fx-think"><g class="orbit">{dots(c)}</g></g>'
            f'<g class="body">{c["body"]}</g>'
            f'<g class="fx fx-press">{fx_press(c)}</g>'
            "</svg>")


def main():
    os.makedirs(f"{ROOT}/svg/static", exist_ok=True)
    for d in (f"{ROOT}/svg", f"{ROOT}/svg/static"):  # drop files of designs that were removed
        for f in os.listdir(d):
            if f.endswith(".svg"):
                os.remove(os.path.join(d, f))
    manifest = []
    for i, c in enumerate(CURSORS, 1):
        n = f"{i:02d}-{c['id']}"
        open(f"{ROOT}/svg/{n}.svg", "w").write(animated_svg(c))
        for s in STATES:
            open(f"{ROOT}/svg/static/{n}-{s}.svg", "w").write(static_svg(c, s))
        h = c["accent"].lstrip("#")
        manifest.append(dict(id=c["id"], name=c["name"], group=c["group"], blurb=c["blurb"], file=f"svg/{n}.svg", hotspot=list(HOT), viewBox=[64, 64], accent=c["accent"], accent_rgb=[int(h[j:j + 2], 16) for j in (0, 2, 4)], states=STATES, static=f"svg/static/{n}-STATE.svg"))
    json.dump(manifest, open(f"{ROOT}/cursors.json", "w"), indent=2)
    tpl = open(f"{ROOT}/src/gallery_tpl.html").read()
    cards = ""
    titles = {"character": "Character cursor", "classic": "Classic cursor: a plain arrow in autumn orange"}
    seen = set()
    for i, c in enumerate(CURSORS, 1):
        if c["group"] not in seen:
            seen.add(c["group"])
            cards += f'<h3 class="group">{titles[c["group"]]}</h3>'
        cells = "".join(f'<figure><div class="cell">{animated_svg(c, s)}</div><figcaption>{s}</figcaption></figure>' for s in STATES)
        cards += f'<section class="card" data-id="{c["id"]}"><header><h2>{i}. {c["name"]}</h2><p>{c["blurb"]}</p></header><div class="states">{cells}</div></section>'
    stage_svgs = "".join(f'<template id="t-{c["id"]}">{animated_svg(c)}</template>' for c in CURSORS)
    html = tpl.replace("<!--CARDS-->", cards).replace("<!--TEMPLATES-->", stage_svgs).replace("/*MANIFEST*/", "const MANIFEST=" + json.dumps([dict(id=m["id"], name=m["name"], accent=m["accent"]) for m in manifest]) + ";")
    open(f"{ROOT}/cursors.html", "w").write(html)
    print(f"wrote {len(CURSORS)} cursors, {len(CURSORS) * len(STATES)} static states")


main()
