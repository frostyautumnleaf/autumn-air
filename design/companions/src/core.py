"""Shared pieces for the Autumn Air companions: base CSS, SVG helpers, wrappers."""
INK = "#2E1D17"

# One state vocabulary for every companion: idle, listening, thinking, speaking.
# The element that carries class av-<id> also carries data-state.  Parts a drawing may use:
#   .sh shadow  .fl float  .lk lean  .hl halo  .ey eyes  .bl blink  .sm smile  .vo mouth (speaking)
#   .th thinking dots  .or orbit group
BASE_CSS = r"""
@A{--fd:5.6s;--fa:-9px;--ox:120px;--oy:120px;--od:18s;--odt:3s}
@A .fl{animation:fl var(--fd) ease-in-out infinite}
@A .sh{transform-box:fill-box;transform-origin:center;animation:sh var(--fd) ease-in-out infinite}
@A .bl{transform-box:fill-box;transform-origin:center;animation:bl 5.4s infinite}
@A .hl{transform-box:fill-box;transform-origin:center;animation:hl 4.2s ease-in-out infinite}
@A .lk{transform-box:view-box;transform-origin:120px 120px;transition:transform .6s cubic-bezier(.3,.7,.3,1)}
@A .ey{transition:transform .4s ease}
@A .vo{opacity:0;transform-box:fill-box;transform-origin:center}
@A .sm{transition:opacity .15s}
@A .th{opacity:0;transition:opacity .3s}
@A .td{transform-box:fill-box;transform-origin:center;animation:td 1.3s ease-in-out infinite}
@A .td:nth-child(2){animation-delay:.18s}
@A .td:nth-child(3){animation-delay:.36s}
@A .or{transform-box:view-box;transform-origin:var(--ox) var(--oy);animation:or var(--od) linear infinite}
@A[data-state=listening] .lk{transform:rotate(-5deg) translateX(-2px)}
@A[data-state=listening] .hl{animation-duration:1.9s}
@A[data-state=thinking] .ey{transform:translateY(-3px)}
@A[data-state=thinking] .th{opacity:1}
@A[data-state=thinking] .or{animation-duration:var(--odt)}
@A[data-state=speaking] .hl{animation-duration:.9s}
@A[data-state=speaking] .sm{opacity:0}
@A[data-state=speaking] .vo{opacity:1;animation:talk .36s ease-in-out infinite}
@keyframes fl{0%,100%{transform:translateY(0)}50%{transform:translateY(var(--fa))}}
@keyframes sh{0%,100%{transform:scale(1);opacity:.95}50%{transform:scale(.8);opacity:.6}}
@keyframes bl{0%,93%,100%{transform:scaleY(1)}96.5%{transform:scaleY(.08)}}
@keyframes hl{0%,100%{transform:scale(1);opacity:.7}50%{transform:scale(1.07);opacity:1}}
@keyframes td{0%,100%{transform:translateY(0) scale(.85);opacity:.5}50%{transform:translateY(-5px) scale(1);opacity:1}}
@keyframes or{to{transform:rotate(360deg)}}
@keyframes talk{0%,100%{transform:scaleY(.35)}50%{transform:scaleY(1.2)}}
@media (prefers-reduced-motion:reduce){@A *{animation:none!important;transition:none!important}}
"""

SHADOW_DEFS = ('<radialGradient id="§-sg"><stop offset="0" stop-color="#3A2417" stop-opacity=".30"/>'
               '<stop offset="1" stop-color="#3A2417" stop-opacity="0"/></radialGradient>')


def shadow(rx=44, cy=228):
    return f'<ellipse class="sh" cx="120" cy="{cy}" rx="{rx}" ry="7" fill="url(#§-sg)"/>'


def eyes(lx, rx, y, erx=6, ery=8, color=INK):
    def one(cx):
        return (f'<g class="bl"><ellipse cx="{cx}" cy="{y}" rx="{erx}" ry="{ery}" fill="{color}"/>'
                f'<circle cx="{cx + 2}" cy="{y - ery * 0.38:.1f}" r="{erx * 0.38:.1f}" fill="#fff"/>'
                f'<circle cx="{cx - 2}" cy="{y + ery * 0.35:.1f}" r="{erx * 0.18:.1f}" fill="#fff" opacity=".7"/></g>')
    return f'<g class="ey">{one(lx)}{one(rx)}</g>'


def cheeks(lx, rx, y, r=6, color="#E8683A", op=0.32):
    return (f'<ellipse cx="{lx}" cy="{y}" rx="{r}" ry="{r * 0.7:.1f}" fill="{color}" opacity="{op}"/>'
            f'<ellipse cx="{rx}" cy="{y}" rx="{r}" ry="{r * 0.7:.1f}" fill="{color}" opacity="{op}"/>')


def mouth(cx, y, w=9, depth=7, color=INK, voice="#7A2E1B"):
    return (f'<path class="sm" d="M{cx - w} {y}Q{cx} {y + depth} {cx + w} {y}" fill="none" stroke="{color}" '
            f'stroke-width="2.8" stroke-linecap="round"/>'
            f'<ellipse class="vo" cx="{cx}" cy="{y + 3}" rx="{w * 0.72:.1f}" ry="{w * 0.62:.1f}" fill="{voice}"/>')


def think_dots(x, y, color="#C2512A", dx=13):
    return (f'<g class="th"><circle class="td" cx="{x}" cy="{y}" r="4.2" fill="{color}"/>'
            f'<circle class="td" cx="{x + dx}" cy="{y - 9}" r="5.4" fill="{color}"/>'
            f'<circle class="td" cx="{x + dx * 2.3:.1f}" cy="{y - 19}" r="7" fill="{color}"/></g>')


LEAF = ('<g id="§-leaf"><path d="M0-10C7-5 7 5 0 11-7 5-7-5 0-10Z"/>'
        '<path d="M0-6V10" stroke="#fff" stroke-opacity=".5" stroke-width="1.2" fill="none"/></g>')


def expand(text, av_id):
    """Replace the @A class token and the § id prefix."""
    return text.replace("@A", ".av-" + av_id).replace("§", av_id)


def svg_inner(av):
    body = av["svg"]
    return expand(f'<defs>{SHADOW_DEFS}{av.get("defs", "")}</defs>{body}', av["id"])


def css_for(av, minify=True):
    css = expand(BASE_CSS + av["css"], av["id"])
    if minify:
        css = "\n".join(l.strip() for l in css.strip().splitlines() if l.strip())
    return css


def standalone_svg(av):
    label = f'{av["name"]}, {av["role"].lower()}: an Autumn Air companion'
    return (f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 240 240" width="240" height="240" '
            f'class="av-{av["id"]}" data-state="idle" role="img" aria-label="{label}">'
            f'<style>{css_for(av)}</style>{svg_inner(av)}</svg>\n')


def inline_svg(av, extra=""):
    label = f'{av["name"]}, {av["role"].lower()}: an Autumn Air companion'
    return (f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 240 240" width="100%" height="100%" '
            f'role="img" aria-label="{label}"{extra}>{svg_inner(av)}</svg>')
