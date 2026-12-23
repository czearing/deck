"""Makes assets/fame.tsv: how well known each retro game is, for ordering games nobody has rated yet.

It's how many languages Wikipedia covers a game in (from Wikidata, CC0), less for games found on every machine.
Usage: python3 tools/fame.py <deck.db>
"""
import json
import re
import sqlite3
import sys
import time
import unicodedata
import urllib.parse
import urllib.request

SYSTEMS = {"A26": "Q206261", "GB": "Q186437", "GBA": "Q188642", "GBC": "Q203992", "GEN": "Q10676", "NES": "Q172742",
           "PCE": "Q1057377", "SNES": "Q183259"}
FAME = """SELECT ?g ?n (COUNT(DISTINCT ?on) AS ?p) WHERE {
  ?g wdt:P400 wd:%s, ?on; wikibase:sitelinks ?n. FILTER(?n > 0) } GROUP BY ?g ?n"""
NAMES = """SELECT ?g ?l WHERE { ?g wdt:P400 wd:%s. { ?g rdfs:label ?l } UNION { ?g skos:altLabel ?l } FILTER(lang(?l) = "en") }"""


def key(title):
    plain = unicodedata.normalize("NFKD", title).encode("ascii", "ignore").decode().lower()
    plain = re.sub(r"\bversion\b.*|^(the|a|an) |, (the|a|an)\b|\bthe\b", "", plain)
    return re.sub(r"[^a-z0-9]", "", plain)


def fetch(query):
    url = "https://query.wikidata.org/sparql?format=json&query=" + urllib.parse.quote(query)
    ask = urllib.request.Request(url, headers={"User-Agent": "deck/0.1 (https://github.com/czearing/deck)"})
    return json.load(urllib.request.urlopen(ask, timeout=120))["results"]["bindings"]


db = sqlite3.connect(sys.argv[1])
out = []
for system, item in SYSTEMS.items():
    fame = {}
    score = {
        r["g"]["value"]: float(r["n"]["value"]) / float(r["p"]["value"]) ** 0.5 for r in fetch(FAME % item)
    }
    time.sleep(2)
    for r in fetch(NAMES % item):
        name = key(r["l"]["value"])
        fame[name] = max(score.get(r["g"]["value"], 0), fame.get(name, 0))
    found = {}
    for (name,) in db.execute("SELECT DISTINCT name FROM known WHERE system=?", [system]):
        title = re.split(r"[(\[]", name)[0].strip()
        if key(title) in fame:
            found[title] = round(fame[key(title)] * 10)
    out += [f"{system}\t{title}\t{n}" for title, n in found.items()]
    best = sorted(found, key=found.get, reverse=True)[:12]
    print(system, len(fame), "known,", len(found), "matched:", ", ".join(best))
    time.sleep(2)
open("assets/fame.tsv", "w").write("\n".join(sorted(out)) + "\n")
