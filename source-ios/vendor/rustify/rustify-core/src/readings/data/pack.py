"""Packs open dictionaries into the files that readings.rs embeds. See NOTICE.md.

    python pack.py mecab-ipadic_2.7.0-20070801+main.orig.tar.gz Unihan.zip
"""
import csv
import io
import pathlib
import struct
import sys
import tarfile
import zipfile
import zlib

TOP = "mecab-ipadic-2.7.0-20070801/"
# Costs are kept in steps of this size.
STEP = 64
# Names of companies, and rare ones of people and places, only get in the way of lyrics.
RARE = {"Noun.org": 0, "Noun.name": 7000, "Noun.place": 7000, "Noun.proper": 7000}
# IPADIC takes these apart, or reads them as nobody sings them.
COUNTED = {"一人": "ひとり", "二人": "ふたり", "二十歳": "はたち"}
COUNTED |= {"何" + a: "なん" + b for a, b in {"度": "ど", "回": "かい", "年": "ねん", "人": "にん", "日": "にち", "番": "ばん", "千": "ぜん", "万": "まん", "時間": "じかん"}.items()}
NOUN = 1285
# How a word is spaced in Latin letters.
JOINS, JOINS_SHORT, OPENS = 1, 2, 4


def kanji(c):
    return "\u3400" <= c <= "\u9fff" or "\uf900" <= c <= "\ufaff" or c in "々〆ヶ"


def hiragana(s):
    return "".join(chr(ord(c) - 0x60) if "\u30a1" <= c <= "\u30f6" else c for c in s)


def shared(a, b):
    n = 0
    while n < len(a) and n < len(b) and a[n] == b[n]:
        n += 1
    return n


def words(tar):
    best = {}
    for m in tar.getmembers():
        if not m.name.endswith(".csv"):
            continue
        name = m.name[len(TOP):-4]
        text = tar.extractfile(m).read().decode("euc_jp")
        for r in csv.reader(io.StringIO(text)):
            surface, context, cost = r[0], int(r[1]), int(r[3])
            written = any(map(kanji, surface))
            if name in RARE and cost >= RARE[name] or written and "文語" in ",".join(r[4:10]):
                continue
            reading = hiragana(r[11]) if written and len(r) > 11 else ""
            key = (surface, context)
            if surface == "他":
                reading = "ほか"
            if key not in best or cost < best[key][0]:
                best[key] = (cost, reading)
    best |= {(surface, NOUN): (2000, reading) for surface, reading in COUNTED.items()}
    return sorted((s.encode("utf-8"), c, cost, s, r) for (s, c), (cost, r) in best.items())


def spacing(tar, n):
    flags = bytearray(n)
    for line in tar.extractfile(TOP + "left-id.def").read().decode("euc_jp").splitlines():
        context, features = line.split(" ", 1)
        kind, sort, *_, base = features.split(",")
        flag = 0
        if kind == "助動詞" and base not in ("だ", "です") or (kind, sort) in (("動詞", "接尾"), ("名詞", "接尾")):
            flag = JOINS
        elif (kind, sort) == ("助詞", "接続助詞") and base in ("て", "で", "ば", "ちゃ", "たって", "つつ", "ながら"):
            flag = JOINS
        elif (kind, sort) == ("動詞", "非自立"):
            flag = JOINS_SHORT
        elif kind == "接頭詞":
            flag = OPENS
        flags[int(context)] = flag
    return flags


def japanese(tar):
    head = tar.extractfile(TOP + "matrix.def").read().decode().split("\n")
    n = int(head[0].split()[0])
    matrix = bytearray(n * n)
    for line in filter(None, head[1:]):
        a, b, c = map(int, line.split())
        matrix[a * n + b] = max(-128, min(127, round(c / STEP))) & 0xFF
    entries = words(tar)
    same, ends, tails, contexts, costs, cut, readings = (bytearray() for _ in range(7))
    last = b""
    for raw, context, cost, surface, reading in entries:
        k = shared(last, raw)
        same.append(k)
        ends.append(len(raw) - k)
        tails += raw[k:]
        last = raw
        contexts += struct.pack("<H", context)
        costs += struct.pack("<h", round(cost / STEP))
        # Kana at the end of a word are read as they are written.
        end = shared(surface[::-1], reading[::-1])
        cut.append(end)
        for c in reading[: len(reading) - end]:
            v = ord(c) - 0x3040
            readings.append(v if 0 < v < 0x57 else 0x57)
        readings.append(0)
    parts = [spacing(tar, n), matrix, same, ends, tails, contexts[0::2], contexts[1::2], costs[0::2], costs[1::2], cut, readings]
    body = b"".join(struct.pack("<I", len(p)) + bytes(p) for p in parts)
    print(len(entries), "Japanese words")
    return body


def chinese(readings):
    sounds, at = [""], [0] * 0x5200
    for line in readings.decode("utf-8").splitlines():
        if "\tkMandarin\t" in line:
            code, _, sound = line.split("\t")
            i = int(code[2:], 16) - 0x4E00
            if 0 <= i < len(at):
                sound = sound.split()[0]
                if sound not in sounds:
                    sounds.append(sound)
                at[i] = sounds.index(sound)
    print(sum(map(bool, at)), "Chinese characters")
    raw = struct.pack(f"<{len(at)}H", *at)
    return raw[0::2] + raw[1::2] + " ".join(sounds).encode("utf-8")


here = pathlib.Path(__file__).parent
unihan = zipfile.ZipFile(sys.argv[2]).read("Unihan_Readings.txt")
for name, data in (("japanese.bin", japanese(tarfile.open(sys.argv[1]))), ("chinese.bin", chinese(unihan))):
    (here / name).write_bytes(zlib.compress(data, 9))
    print(name, len(data), "bytes, packed", (here / name).stat().st_size)
