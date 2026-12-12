#!/usr/bin/env python3
"""Extrait les textes affichés d'app.js / tutoriels.js : chaque morceau de texte entre deux balises HTML, avec les
${…} remplacés par {0}, {1}… Sortie : fr.json (liste triée). La traduction anglaise est dans en.json
({ "texte fr": "texte en" }, mêmes {n}). Relancer après avoir ajouté des textes : les nouveaux sont listés à part."""
import json, re, sys, pathlib
ICI = pathlib.Path(__file__).parent
UI = ICI.parent / "ui"
LETTRES = re.compile(r"[A-Za-zÀ-ÿœŒ]{2,}")
FRANCAIS = re.compile(r"[àâçéèêëîïôûùüÿœÀÂÇÉÈÊÎÔÛ]|\b(le|la|les|un|une|des|du|de|et|ou|sur|pour|avec|sans|dans|ce|cette|tes|ton|ta|ses|son|sa|pas|est|sont|à|en|au|aux|ne|ni|tout|tous|toute|mise|les)\b", re.I)

def scanner(src):
    """Parcourt du JavaScript : rend chaque chaîne ('…', "…") et chaque gabarit `…` (parties fixes jointes par {n}),
    y compris ceux imbriqués dans les ${…} des gabarits."""
    sortie = []
    def code(i, fin_accolade=False):
        prof = 0
        while i < len(src):
            c = src[i]
            if src.startswith("//", i):
                i = src.find("\n", i); i = len(src) if i < 0 else i
            elif src.startswith("/*", i):
                i = src.find("*/", i + 2); i = len(src) if i < 0 else i + 2
            elif c in "'\"":
                j = i + 1
                while j < len(src) and src[j] != c and src[j] != "\n":
                    j += 2 if src[j] == "\\" else 1
                sortie.append(src[i + 1:j]); i = j + 1
            elif c == "`":
                i = gabarit(i + 1)
            elif c == "{":
                prof += 1; i += 1
            elif c == "}":
                if fin_accolade and prof == 0:
                    return i + 1
                prof -= 1; i += 1
            else:
                i += 1
        return i
    def gabarit(i):
        parts, n = [], 0
        while i < len(src):
            if src[i] == "\\":
                parts.append(src[i:i + 2]); i += 2
            elif src[i] == "`":
                sortie.append("".join(parts)); return i + 1
            elif src.startswith("${", i):
                parts.append("{%d}" % n); n += 1
                i = code(i + 2, fin_accolade=True)
            else:
                parts.append(src[i]); i += 1
        return i
    code(0)
    return sortie

def morceaux(texte):
    texte = texte.replace("\\'", "'").replace('\\"', '"')
    attributs = re.findall(r'(?:title|placeholder|aria-label|data-tip)=(?:"([^"]*)"|\'([^\']*)\')', texte)
    for m in [x or y for x, y in attributs] + re.split(r"<[^>]*>", texte):
        m = re.sub(r"\s+", " ", m.replace("&nbsp;", " ")).strip()
        if not LETTRES.search(m.replace("{", " ")):
            continue
        if " " in m.strip():
            if FRANCAIS.search(m):
                yield m
        elif re.fullmatch(r"[A-ZÀ-ÖØ-Þ][a-zß-ÿœ'’]{2,}[.…]?", m) or (re.search(r"[à-ÿœ]", m) and re.fullmatch(r"[A-Za-zÀ-ÿœ'’….-]+", m)):
            # un libellé d'un mot : « Suivi », « Paramètres », « prêt » (pas un nom de code : ni chiffres ni majuscules dedans)
            yield m

trouves, trouves_rust = set(), set()
for nom in ["app.js", "tutoriels.js", "index.html"]:
    s = (UI / nom).read_text()
    for x in (scanner(s) if nom.endswith(".js") else [s]):
        for t in morceaux(x):
            trouves.add(t)
    # attributs HTML statiques de index.html déjà couverts ; texte brut de index.html
# Messages venus du programme (erreurs, états de la ferme, compte Apple, pages de l'app de l'iPhone) : chaînes Rust affichées
RUST = [ICI.parent / "src", ICI.parent.parent / "scx-ferme" / "src", ICI.parent.parent / "scx-apple" / "src", ICI.parent.parent / "scx-iphone" / "src"]
for dossier in RUST:
    for f in sorted(dossier.rglob("*.rs")):
        src = re.sub(r"^\s*//.*$", "", f.read_text(), flags=re.M)
        for m in re.finditer(r'(?<![A-Za-z0-9_])"((?:[^"\\]|\\.)*)"', src):
            x = m.group(1)
            if "\\n" in x and len(x) > 200:
                continue
            n = [0]
            def ph(_):
                n[0] += 1
                return "{%d}" % (n[0] - 1)
            x = re.sub(r"\{\{|\}\}", "", x)
            x = re.sub(r"\{[^{}]*\}", ph, x)
            for t in morceaux(x):
                trouves_rust.add(t)
liste = sorted(trouves | trouves_rust)
(ICI / "fr.json").write_text(json.dumps(liste, ensure_ascii=False, indent=1))
en = json.loads((ICI / "en.json").read_text()) if (ICI / "en.json").exists() else {}
manque = [t for t in liste if t not in en]
print(f"{len(liste)} textes, {len(manque)} sans traduction")
if "--ecrire" in sys.argv:
    # dictionnaire chargé par l'app (ui/langue-en.js) : seulement les textes encore présents
    garde = en
    (UI / "langue-en.js").write_text("// Produit par i18n/extraire.py --ecrire depuis i18n/en.json : ne pas modifier à la main.\nwindow.TRADUCTION_EN = "
                                     + json.dumps(garde, ensure_ascii=False, indent=0) + ";\n")
    print("ui/langue-en.js écrit :", len(garde), "textes")
if "--manque" in sys.argv:
    print(json.dumps(manque, ensure_ascii=False, indent=1))
