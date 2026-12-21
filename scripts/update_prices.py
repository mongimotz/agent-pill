"""Refreshes resources/prices.json, the price list that ships with the app.

Downloads OpenRouter's public model list and keeps id, canonical slug and
pricing, in the same form the app writes to its cache (see trim() in src/prices.rs).

Usage: python scripts/update_prices.py
"""
import datetime, json, pathlib, urllib.request

URL = "https://openrouter.ai/api/v1/models"
out = pathlib.Path(__file__).resolve().parent.parent / "resources" / "prices.json"

data = json.load(urllib.request.urlopen(URL, timeout=30))["data"]
models = [
    {"id": m["id"], "slug": m.get("canonical_slug"), "pricing": m.get("pricing")}
    for m in data
    if ":" not in m["id"] and not m["id"].startswith("~")
]
doc = {"source": URL, "updated": datetime.date.today().isoformat(), "models": models}
out.write_text(json.dumps(doc, separators=(",", ":")), encoding="utf-8")
print(f"{len(models)} models -> {out} ({out.stat().st_size // 1024} KB)")
