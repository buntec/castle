#!/usr/bin/env python3
"""Regenerate frontend/src/map/world.json, the offline basemap of the web UI.

    python3 scripts/basemap.py

Downloads Natural Earth's 1:50m countries (https://www.naturalearthdata.com/,
public domain) and keeps what the map draws: each country's name, a point to
label it at and its outlines, rounded to 0.01 degrees (about 1 km) and
delta-encoded to keep the binary small.
"""

import json
import os
import sys
import tempfile
import urllib.request

# A release, not a branch: the same map every time.
RELEASE = "v5.1.2"
URL = (
    f"https://raw.githubusercontent.com/nvkelso/natural-earth-vector/{RELEASE}/"
    "geojson/ne_50m_admin_0_countries.geojson"
)
OUT = os.path.join(
    os.path.dirname(os.path.abspath(__file__)), "..", "frontend", "src", "map", "world.json"
)
# Coordinates are stored as integers in these units of a degree.
SCALE = 100


def ring(points):
    """[x0, y0, dx1, dy1, …] in 1/SCALE degrees, without repeated points."""
    q = []
    for lon, lat in points:
        p = (round(lon * SCALE), round(lat * SCALE))
        if not q or p != q[-1]:
            q.append(p)
    # The closing point repeats the first: drawing closes the ring anyway.
    if len(q) > 1 and q[0] == q[-1]:
        q.pop()
    if len(q) < 3:
        return None
    out = [q[0][0], q[0][1]]
    for (x0, y0), (x1, y1) in zip(q, q[1:]):
        out += [x1 - x0, y1 - y0]
    return out


def main():
    with tempfile.TemporaryDirectory() as tmp:
        path = os.path.join(tmp, "countries.geojson")
        print("downloading Natural Earth countries", file=sys.stderr)
        urllib.request.urlretrieve(URL, path)
        with open(path, encoding="utf-8") as f:
            data = json.load(f)

    countries = []
    for feature in data["features"]:
        props, geom = feature["properties"], feature["geometry"]
        polys = geom["coordinates"] if geom["type"] == "MultiPolygon" else [geom["coordinates"]]
        rings = [r for p in polys for r in map(ring, p) if r is not None]
        if not rings:
            continue
        countries.append(
            {
                "name": props["NAME"],
                "label": [round(props["LABEL_X"], 2), round(props["LABEL_Y"], 2)],
                # Larger countries get their label at lower zoom levels.
                "rank": props["LABELRANK"],
                "rings": rings,
            }
        )
    countries.sort(key=lambda c: c["name"])
    os.makedirs(os.path.dirname(OUT), exist_ok=True)
    with open(OUT, "w", encoding="utf-8", newline="\n") as f:
        json.dump(
            {
                "source": f"Natural Earth {RELEASE} 1:50m Admin 0 Countries, public domain",
                "scale": SCALE,
                "countries": countries,
            },
            f,
            separators=(",", ":"),
            ensure_ascii=False,
        )
        f.write("\n")
    points = sum(len(r) // 2 for c in countries for r in c["rings"])
    print(f"wrote {len(countries)} countries, {points} points", file=sys.stderr)


if __name__ == "__main__":
    main()
