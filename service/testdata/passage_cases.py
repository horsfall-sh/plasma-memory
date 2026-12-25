# SPDX-License-Identifier: AGPL-3.0-only
# Copyright 2026 James Horsfall
"""Writes passage-cases.json, next to this file: a second program with the rule of
`passage` in src/rank.rs, over made-up text. The test there wants the same characters.

    python3 -I service/testdata/passage_cases.py
"""

import collections
import json
import os
import random
import re

STOPWORDS = set(
    "a an and are as at be by can do does for from has have how i in is it its of on or our the this to was we "
    "what when where which who why will with did should would could there their they them then than that these "
    "those into out about over under use used using get got any all not no yes vs via per".split()
)


def words(text):
    run = "".join(c if c.isalnum() else " " for c in text)
    return [w.lower() for w in run.split() if len(w) >= 2]


def stem(word):
    if len(word) <= 4:
        return word
    for end in ("ing", "ed", "es", "s"):
        if word.endswith(end):
            return word[: -len(end)]
    return word


def question(asked):
    kept = [w for w in words(asked) if w not in STOPWORDS]
    return " ".join(kept) if kept else asked


def pieces(text):
    out = []
    for part in re.split(r"(?<=[.;!?])\s+|\n+", text):
        while len(part) > 400:
            end = part.rfind(" ", 200, 400)
            end = end if end >= 0 else 400
            out.append(part[:end])
            part = part[end:]
        if part.strip():
            out.append(part)
    return out


def passage(text, asked, most):
    parts = pieces(text)
    ask = {stem(w) for w in words(question(asked))}
    holds = [sorted({stem(w) for w in words(p)} & ask) for p in parts]
    held_by = collections.Counter(w for held in holds for w in held)
    worth = {}
    for i in range(1, len(parts)):
        if holds[i]:
            total = 0.0
            for w in holds[i]:
                total += 1.0 / held_by[w]
            worth[i] = total + 1e-6 * (len(parts) - i)
    used = min(len(parts[0]), most) if parts else 0
    kept = []
    for i in sorted(worth, key=lambda i: -worth[i]):
        if used + len(parts[i]) + 3 <= most:
            kept.append(i)
            used += len(parts[i]) + 3
    out = parts[0] if parts else ""
    last = 0
    for i in sorted(kept):
        out += (" … " if i > last + 1 else " ") + parts[i]
        last = i
    return out[:most]


# Made up for this file: a shared workshop, a kitchen and a garden.
SENTENCES = [
    "The workshop opens at nine on weekdays.",
    "Sharpened chisels go back into the wooden rack.",
    "Who borrowed the long saw is written on the board;",
    "The dust extractor needs a new filter every second month!",
    "Glue joints are clamped overnight before anyone sands them.",
    "Is the lathe switched off at the wall?",
    "Offcuts longer than a forearm are kept for later projects.",
    "The kettle in the corner was repaired twice.",
    "Seed trays are watered from below, never from above.",
    "Tomatoes are moved outdoors when the nights stay warm.",
    "The compost bins are turned on the first Saturday.",
    "Slugs were eating the lettuces, so a copper strip went round the bed.",
    "Bread dough rests in the cold room until morning.",
    "The oven runs hot on the left side, so trays are swapped halfway.",
    "Jars are labelled with what is in them and when it was made.",
    "Ada keeps the spare keys in the drawer under the till.",
    "Ben checks the fire blanket and the first aid box.",
    "The café next door lends its trolley: bring it back the same day.",
    "Version 2 of the rota starts in spring.",
    "Nothing is painted near the baking table.",
]
LONG = (
    "Before the first frost the whole group goes through the garden bed by bed, lifting the tender plants into pots, "
    "covering what has to stay with old sheets weighted by stones, draining the hose and the barrel so that neither "
    "splits, oiling the blades of every tool that was left out, counting the seed packets against the list on the "
    "shed door and writing down which of the beds did well this year and which will rest until the soil is better "
    "and somebody has found the time to dig in the leaves that the lime tree drops over the fence every single autumn "
    "without fail, much to the annoyance of the neighbours who sweep the path."
)
ASK = [
    "When does the workshop open?",
    "Where are the chisels kept?",
    "How often does the dust extractor need a filter?",
    "What protects the lettuces from slugs?",
    "why is bread dough left in the cold room",
    "Who keeps the spare keys?",
    "the and of",
    "What happens to the tools before the frost?",
    "Which side of the oven runs hot?",
    "when are tomatoes watered and moved",
]


def document(n):
    rng = random.Random(n)
    chosen = rng.sample(SENTENCES, 12)
    if n % 3 == 0:
        chosen.insert(rng.randrange(1, len(chosen)), LONG)
    if n % 7 == 0:
        chosen.insert(3, "x" * 450)
    text = "# Notes of week %d\n\n" % (n + 1)
    for i, sentence in enumerate(chosen):
        text += sentence + ("\n\n" if i % 4 == 3 else "\n" if i % 4 == 1 else " ")
    return text.strip()


def cases():
    out = []
    for n in range(20):
        text, asked = document(n), ASK[n % len(ASK)]
        for part, cap in ((text, 500), (text.replace("\n", " "), 300), (text[40:700], 12 if n % 4 == 0 else 160)):
            out.append({"question": asked, "cap": cap, "text": part, "want": passage(part, asked, cap)})
    return out


if __name__ == "__main__":
    with open(os.path.join(os.path.dirname(os.path.abspath(__file__)), "passage-cases.json"), "w") as out:
        json.dump(cases(), out, indent=0, ensure_ascii=False)
        out.write("\n")
