import math
from core import *

AV = []


def add(**kw):
    AV.append(kw)



# ───────────────────────── 4 ─────────────────────────
add(id="drift", name="Drift", role="Dusk cloud",
    blurb="A cloud puff at sunset that lets dandelion seeds go when it has something to say.",
    palette=["#FFF9EC", "#FDDDB1", "#F0A08A", "#C2512A"],
    states=dict(idle="The puffs breathe and a seed lifts off now and then.",
                listening="No seeds drift off; the cloud leans toward you.",
                thinking="Thought bubbles rise from the top.",
                speaking="Seeds stream away on each phrase."),
    defs='''<linearGradient id="§-cl" gradientUnits="userSpaceOnUse" x1="0" y1="66" x2="0" y2="182"><stop offset="0" stop-color="#FFF9EC"/><stop offset=".55" stop-color="#FDDDB1"/><stop offset="1" stop-color="#F0A08A"/></linearGradient>
<g id="§-seed"><path d="M0 0V17" stroke="#8C6A4A" stroke-width="1.5" stroke-linecap="round"/><g stroke="#FFF1CF" stroke-width="1.4" stroke-linecap="round"><path d="M0 0L-10-9M0 0L-6-12M0 0L0-13M0 0L6-12M0 0L10-9"/></g><g fill="#FFF1CF"><circle cx="-10" cy="-9" r="1.3"/><circle cx="-6" cy="-12" r="1.3"/><circle cx="0" cy="-13" r="1.3"/><circle cx="6" cy="-12" r="1.3"/><circle cx="10" cy="-9" r="1.3"/></g></g>''' + LEAF,
    css='''@A{--fd:7s;--fa:-8px}
@A .bp{transform-box:fill-box;transform-origin:center;animation:bp 5s ease-in-out infinite}
@A .bp:nth-child(2){animation-delay:-1.2s}@A .bp:nth-child(3){animation-delay:-2.4s}@A .bp:nth-child(4){animation-delay:-3.6s}@A .bp:nth-child(5){animation-delay:-.6s}
@A .sd{opacity:0;animation:sd 7s ease-in infinite}
@A[data-state=listening] .sd{animation-play-state:paused;opacity:0}
@A[data-state=speaking] .sd{animation-duration:2.6s}
@keyframes bp{0%,100%{transform:scale(1)}50%{transform:scale(1.04)}}
@keyframes sd{0%{transform:translate(0,0) rotate(0);opacity:0}12%{opacity:1}100%{transform:translate(var(--dx),var(--dy)) rotate(55deg);opacity:0}}''',
    svg=shadow(46) + '''<g class="fl"><g class="lk">
<g fill="url(#§-cl)"><circle class="bp" cx="120" cy="126" r="46"/><circle class="bp" cx="80" cy="140" r="32"/><circle class="bp" cx="160" cy="140" r="34"/><circle class="bp" cx="96" cy="104" r="30"/><circle class="bp" cx="142" cy="102" r="32"/><rect x="52" y="140" width="136" height="38" rx="19"/></g>
<circle cx="92" cy="96" r="12" fill="#fff" opacity=".4"/><circle cx="76" cy="124" r="7" fill="#fff" opacity=".3"/>
<use class="sd" href="#§-seed" x="168" y="90" style="--dx:42px;--dy:-58px"/>
<use class="sd" href="#§-seed" x="150" y="76" style="--dx:30px;--dy:-52px;animation-delay:2.3s"/>
<use class="sd" href="#§-seed" x="180" y="108" style="--dx:36px;--dy:-44px;animation-delay:4.6s"/>
<use class="sd" href="#§-seed" x="86" y="78" style="--dx:-34px;--dy:-52px;animation-delay:1.2s"/>
<use href="#§-leaf" transform="translate(114 74) rotate(-30) scale(1.55)" fill="#C2512A"/>
''' + cheeks(90, 154, 144, 7, "#E8683A", .4) + eyes(104, 140, 128, 6, 8) + mouth(122, 142, 9, 8) + think_dots(176, 70, "#F0A08A") + '</g></g>')


# ───────────────────────── 10 ─────────────────────────
ring = ""
hues = ["#F7C948", "#F2A33A", "#EE8A2F", "#E0612A", "#C2512A", "#A13224", "#C2512A", "#EE8A2F", "#F2A33A", "#F7C948"]
for i in range(10):
    a = i * 36
    x = 120 + 88 * math.sin(math.radians(a))
    y = 112 - 88 * math.cos(math.radians(a))
    ring += f'<use href="#§-leaf" transform="translate({x:.1f} {y:.1f}) rotate({a + 90}) scale(1.35)" fill="{hues[i]}"/>'
add(id="mistral", name="Mistral", role="Voice orb",
    blurb="The quiet option. No face, just a glass orb of drifting color ringed by leaves. The orb itself is the voice.",
    palette=["#FFF4DA", "#F2A33A", "#D9582B", "#8E2C3A"],
    states=dict(idle="Colors turn slowly inside the glass; the leaf ring circles.",
                listening="The orb swells and ripples spread outward.",
                thinking="Colors churn and the leaf ring spins.",
                speaking="The whole orb pulses with the voice."),
    defs='''<clipPath id="§-cp"><circle cx="120" cy="112" r="58"/></clipPath>
<radialGradient id="§-base" cx=".4" cy=".35" r=".8"><stop offset="0" stop-color="#FFF4DA"/><stop offset="1" stop-color="#F9C77A"/></radialGradient>
<radialGradient id="§-in" cx=".5" cy=".5" r=".5"><stop offset=".62" stop-color="#6B1F2B" stop-opacity="0"/><stop offset="1" stop-color="#6B1F2B" stop-opacity=".34"/></radialGradient>
<radialGradient id="§-halo"><stop offset="0" stop-color="#F9C77A" stop-opacity=".55"/><stop offset="1" stop-color="#F9C77A" stop-opacity="0"/></radialGradient>
<radialGradient id="§-cr" cx=".4" cy=".4" r=".7"><stop offset="0" stop-color="#fff"/><stop offset="1" stop-color="#FFD58A" stop-opacity="0"/></radialGradient>''' + LEAF,
    css='''@A{--ox:120px;--oy:112px;--od:36s;--odt:2.4s;--fa:-7px;--fd:6s;--bt:11s}
@A[data-state=thinking]{--bt:2.6s}
@A .b{transform-box:view-box;transform-origin:120px 112px;animation:bo var(--bt) linear infinite}
@A .b2{animation-direction:reverse;animation-duration:calc(var(--bt) * 1.3)}
@A .b3{animation-duration:calc(var(--bt) * 1.7)}
@A .orb{transform-box:view-box;transform-origin:120px 112px;transition:transform .5s ease}
@A[data-state=listening] .orb{transform:scale(1.07)}
@A[data-state=speaking] .orb{animation:mp .5s ease-in-out infinite}
@A .rp{opacity:0;transform-box:view-box;transform-origin:120px 112px}
@A[data-state=listening] .rp{animation:rp 1.9s ease-out infinite}
@A[data-state=listening] .rp2{animation-delay:.95s}
@A .core{transform-box:fill-box;transform-origin:center;animation:hl 3.6s ease-in-out infinite}
@keyframes bo{to{transform:rotate(360deg)}}
@keyframes mp{0%,100%{transform:scale(1)}50%{transform:scale(1.09)}}
@keyframes rp{0%{transform:scale(1);opacity:.7}100%{transform:scale(1.55);opacity:0}}''',
    svg=shadow(46) + f'''<g class="fl"><g class="lk">
<circle class="hl" cx="120" cy="112" r="92" fill="url(#§-halo)"/>
<circle class="rp" cx="120" cy="112" r="58" fill="none" stroke="#F2A33A" stroke-width="2.2"/><circle class="rp rp2" cx="120" cy="112" r="58" fill="none" stroke="#D9582B" stroke-width="1.6"/>
<g class="or">{ring}</g>
<g class="orb"><circle cx="120" cy="112" r="58" fill="url(#§-base)"/>
<g clip-path="url(#§-cp)"><ellipse class="b b1" cx="120" cy="112" rx="74" ry="34" fill="#F2A33A" opacity=".85"/><ellipse class="b b2" cx="120" cy="112" rx="38" ry="76" fill="#E0702A" opacity=".6"/><ellipse class="b b3" cx="132" cy="122" rx="52" ry="46" fill="#C9506A" opacity=".4"/><circle class="core" cx="112" cy="104" r="26" fill="url(#§-cr)"/></g>
<circle cx="120" cy="112" r="58" fill="url(#§-in)"/><circle cx="120" cy="112" r="58" fill="none" stroke="#fff" stroke-opacity=".6" stroke-width="2"/>
<path d="M80 80A52 52 0 0 1 112 62" stroke="#fff" stroke-opacity=".8" stroke-width="5" fill="none" stroke-linecap="round"/><circle cx="126" cy="60" r="2.4" fill="#fff" opacity=".8"/></g>
</g></g>''')
