# SPDX-License-Identifier: MIT
"""Run exact comparisons. Known differences stay visible and fail --strict."""
import argparse
from collections import Counter
import hashlib
import json
from measure import HERE, OUT, SUFFIX, probe

# Reviewed pattern divergences on the pinned Chromium. Keep the identity
# of each failure, so a new regression cannot hide behind a passing count.
PATTERN_GAPS = set("""
en-GB/h12 de-DE/default de-DE/h12 fr-FR/h12 es-ES/hm es-ES/hms es-ES/combined
es-ES/verbose pt-BR/h12 ja-JP/default zh-CN/h12 pl-PL/default pl-PL/short
pl-PL/combined pl-PL/h12 sv-SE/h12 ru-RU/h12
""".split())


def verify(condition, message):
    if not condition:
        raise RuntimeError(message)


def check_parts(row):
    if row["group"] in ("format", "fields"):
        verify(len(row["value"]) == 2, str(row))
        for item in row["value"]:
            verify(item["text"] and item["text"] == "".join(p["value"] for p in item["parts"]),
                   f"parts fail to reconstruct {item}")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("reference", nargs="?", default="chromium", choices=["chromium", "node", "oxreact"])
    parser.add_argument("--strict", action="store_true", help="also fail on all recorded differences")
    args = parser.parse_args()
    ref = json.loads((OUT / (args.reference + ".json")).read_text(encoding="utf-8"))
    verify(ref["mode"] == args.reference, "wrong reference file")
    source = (HERE / "cases.js").read_text(encoding="utf-8")
    measurement = json.loads((OUT / "size.json").read_text(encoding="utf-8"))
    for name in ("control", "datetime"):
        blob = (OUT / (name + SUFFIX)).read_bytes()
        verify(hashlib.sha256(blob).hexdigest() == measurement["hashes"][name], "remeasure " + name)
    verify(probe("control", "JSON.stringify(typeof Intl.DateTimeFormat)") == "undefined", "control changed")
    candidate = probe("datetime", source)
    counts = Counter()
    matches = Counter()
    differences = []
    unexpected = []
    keys = set()
    for expected, actual in zip(ref["rows"], candidate, strict=True):
        group, case = expected["group"], expected["id"]
        key = (group, case)
        verify((actual["group"], actual["id"]) == key and key not in keys, f"wrong case {key}")
        keys.add(key)
        counts[group] += 1
        check_parts(actual)
        check_parts(expected)
        equal = actual == expected
        if equal:
            matches[group] += 1
        else:
            differences.append({"reference": expected, "quickjs": actual})
        if group == "unsupported":
            valid = "value" in expected and actual.get("error") == "RangeError"
        elif group == "missing":
            valid = "value" in expected and not equal and (case == "date-prototype" or actual.get("value") == "undefined")
        elif group == "invalid":
            valid = equal and "error" in expected
        elif group == "format" and case in PATTERN_GAPS:
            valid = not equal and "value" in actual and "value" in expected
        else:
            valid = equal and "value" in actual
        if not valid:
            unexpected.append(key)
    summary = {g: {"exact": matches[g], "total": n} for g, n in counts.items()}
    report = {"reference": args.reference, "version": ref["version"], "hashes": measurement["hashes"],
              "cases": len(keys), "exact": sum(matches.values()), "groups": summary,
              "unexpected": unexpected, "differences": differences}
    name = OUT / ("compare-" + args.reference + ".json")
    name.write_text(json.dumps(report, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    print(args.reference, summary, f"{sum(matches.values())}/{len(keys)} exact, {len(differences)} differences")
    verify(counts == {"format": 210, "fields": 12, "semantics": 7, "invalid": 33,
                      "unsupported": 16, "missing": 4}, "test inventory changed")
    verify(not unexpected, f"unreviewed result changes {unexpected}, see {name}")
    if args.strict and differences:
        raise SystemExit(f"Compatibility failure. See {name}")


if __name__ == "__main__":
    main()
