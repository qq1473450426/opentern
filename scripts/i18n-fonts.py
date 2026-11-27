#!/usr/bin/env python3
"""Builds the small fonts that draw the interface in Russian, Hindi,
Japanese and Chinese: crates/app/assets/fonts/i18n/.

The interface fonts are Latin only and many computers have no Chinese or
Japanese font, so each script gets a subset of an open font (Inter, Noto
Sans; SIL Open Font License) with what the catalogs use. The Chinese font
also carries all of GB2312, the hanzi and symbols a Chinese keyboard
writes, so Chinese in the user's own Pine scripts and names renders too,
not only the translated interface. Re-run after the catalogs change (a
test says when a character is missing):

    pip install fonttools
    python3 scripts/i18n-fonts.py             # every script
    python3 scripts/i18n-fonts.py chinese     # only the named ones
"""

import pathlib
import re
import sys
import tempfile
import urllib.request

from fontTools import subset
from fontTools.ttLib import TTFont
from fontTools.varLib import instancer

ROOT = pathlib.Path(__file__).resolve().parent.parent
LOCALES = ROOT / "crates/app/locales"
OUT = ROOT / "crates/app/assets/fonts/i18n"
BASE = "https://github.com/google/fonts/raw/main/ofl/"
SOURCES = {
    "cyrillic": ("inter/Inter%5Bopsz,wght%5D.ttf", "Inter"),
    "devanagari": ("notosansdevanagari/NotoSansDevanagari%5Bwdth,wght%5D.ttf", "Noto Sans Devanagari"),
    "japanese": ("notosansjp/NotoSansJP%5Bwght%5D.ttf", "Noto Sans JP"),
    "chinese": ("notosanssc/NotoSansSC%5Bwght%5D.ttf", "Noto Sans SC"),
}
# Language names in the picker, whatever the language.
NAMES = "日本語简体中文"
# GB2312 has ▲, △ and ▽ but not ▼; scripts label with both ("▼ Sell"),
# and Noto Sans SC draws it, so carry it too.
EXTRA = "▼"
KANA = "".join(map(chr, [*range(0x3000, 0x3040), *range(0x3041, 0x30FF), *range(0xFF01, 0xFF5F)]))


def used(code):
    text = (LOCALES / f"{code}.po").read_text(encoding="utf-8")
    return {c for s in re.findall(r'^(?:msgstr )?"(.*)"$', text, re.M) for c in s if ord(c) > 0x24F}


def gb2312():
    """Every character GB2312 encodes: 6763 hanzi plus the symbol rows.

    The interface catalogs only use a few hundred of them, but user scripts
    and names are Chinese too and are drawn with the same font.
    """
    chars = set()
    for hi in range(0xA1, 0xF8):
        for lo in range(0xA1, 0xFF):
            try:
                chars.add(bytes((hi, lo)).decode("gb2312"))
            except UnicodeDecodeError:
                pass
    return chars


def chars(name):
    if name == "cyrillic":
        return set(map(chr, range(0x400, 0x460))) | set("№")
    if name == "devanagari":
        return set(map(chr, range(0x900, 0x980))) | set("‌‍₹")
    if name == "chinese":
        return used("zh-Hans") | gb2312() | set(EXTRA) | set(NAMES) | set(KANA)
    return used("ja") | set(NAMES) | set(KANA)


def main():
    names = list(dict.fromkeys(sys.argv[1:])) or list(SOURCES)
    unknown = [n for n in names if n not in SOURCES]
    if unknown:
        sys.exit(f"unknown script {', '.join(unknown)}; pick from {', '.join(SOURCES)}")
    # The 17 MB sources are downloaded once and kept, so a re-run is quick.
    cache = pathlib.Path(tempfile.gettempdir()) / "opentern-i18n-fonts"
    cache.mkdir(parents=True, exist_ok=True)
    OUT.mkdir(parents=True, exist_ok=True)
    for name in names:
        url, family = SOURCES[name]
        src = cache / f"{name}.ttf"
        if not src.exists():
            urllib.request.urlretrieve(BASE + url, src)
        for weight, label in ((400, "Regular"), (560, "Medium")):
            font = TTFont(src)
            axes = {a.axisTag: a.defaultValue for a in font["fvar"].axes}
            axes["wght"] = weight
            if "opsz" in axes:
                axes["opsz"] = 14
            font = instancer.instantiateVariableFont(font, axes)
            opts = subset.Options()
            opts.layout_features = ["*"] if name == "devanagari" else ["kern", "mark", "mkmk", "ccmp", "locl"]
            opts.hinting = False
            opts.name_IDs = [0, 1, 2, 13, 14]
            opts.notdef_outline = True
            s = subset.Subsetter(opts)
            s.populate(unicodes=[ord(c) for c in chars(name)])
            s.subset(font)
            out = OUT / f"{name}-{label}.ttf"
            font.save(out)
            print(f"{out.name}: {len(font.getBestCmap())} characters, {out.stat().st_size // 1024} KB ({family})")


main()
