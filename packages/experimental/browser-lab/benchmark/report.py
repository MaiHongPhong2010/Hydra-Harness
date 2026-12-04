"""Report paired BrowserGym results and fail closed on incomplete measurements."""

from argparse import ArgumentParser
from collections import defaultdict
from math import ceil
from pathlib import Path
from statistics import median
import json


STANDARD = ("click-button", "choose-list", "click-dialog", "click-collapsible-2", "click-tab-2",
            "use-autocomplete", "scroll-text", "search-engine")
MINIWOB = {("miniwob." + task, seed, None) for task in STANDARD for seed in range(1, 6)}


def summarize(rows):
    elapsed = sorted(row["elapsedMs"] for row in rows)
    complete = sum(row["score"] == 1 and row["terminal"] for row in rows)
    fields = ("mainInputTokens", "childInputTokens", "pageReads")
    accounted = [row for row in rows if all(type(row.get(key)) is int and row[key] >= 0 for key in fields)]
    usage = len(accounted) == len(rows)
    result = {"episodes": len(rows), "completed": complete, "completionRate": complete / len(rows),
              "timeouts": sum("timed out" in row.get("error", "").lower() for row in rows),
              "medianMs": median(elapsed), "p95Ms": elapsed[ceil(len(elapsed) * 0.95) - 1]}
    result["accountedEpisodes"] = len(accounted)
    result.update({key: sum(row[key] for row in rows) if usage else None for key in fields})
    result["inputTokens"] = result["mainInputTokens"] + result["childInputTokens"] if usage else None
    return result


def compare(results):
    groups = defaultdict(dict)
    for row in results:
        key = row["task"], row["seed"], row.get("phase")
        if key in groups[row["variant"]]:
            raise ValueError(f"Duplicate BrowserGym episode {key} in {row['variant']}")
        groups[row["variant"]][key] = row
    required = ("electron", "cef-full", "cef-memory")
    measurement = all(MINIWOB <= groups[variant].keys() for variant in required)
    viewports_match = measurement and all(
        groups["electron"][episode].get("viewport") and
        all(groups[variant][episode].get("viewport") == groups["electron"][episode]["viewport"] for variant in required)
        for episode in MINIWOB
    )
    models = {row.get("model") for rows in groups.values() for row in rows.values() if not row["scripted"]}
    metrics = {variant: summarize(list(rows.values())) for variant, rows in groups.items() if rows}
    miniwob = {variant: summarize([row for key, row in rows.items() if key in MINIWOB])
               for variant, rows in groups.items() if MINIWOB.intersection(rows)}
    enough = measurement and viewports_match and len(models) == 1 and None not in models and all(
        miniwob[variant]["inputTokens"] is not None for variant in required
    ) and all(not row["scripted"] for rows in groups.values() for row in rows.values())
    savings = None
    eligible = False
    if enough:
        baseline = miniwob["electron"]
        candidate = miniwob["cef-memory"]
        tokens_before = baseline["inputTokens"]
        tokens_after = candidate["inputTokens"]
        if tokens_before > 0 and baseline["medianMs"] > 0:
            savings = {"inputTokens": 1 - tokens_after / tokens_before,
                       "medianTime": 1 - candidate["medianMs"] / baseline["medianMs"],
                       "completionLoss": baseline["completionRate"] - candidate["completionRate"]}
            eligible = savings["inputTokens"] >= 0.2 and savings["medianTime"] >= 0.1 and savings["completionLoss"] <= 0.05
    ablation = {}
    for phase in ("memory-cold", "memory-stable", "memory-warm"):
        keys = [("hydra.catalog", seed, phase) for seed in range(1, 6)]
        metrics_for_phase = {}
        for variant in ("cef-delta", "cef-memory"):
            rows = [groups[variant].get(key) for key in keys]
            if all(rows):
                metrics_for_phase[variant] = summarize(rows)
        if len(metrics_for_phase) == 2:
            without = metrics_for_phase["cef-delta"]
            with_memory = metrics_for_phase["cef-memory"]
            pairs = [(groups["cef-delta"][key], groups["cef-memory"][key]) for key in keys]
            paired = all(left.get("viewport") and left["viewport"] == right.get("viewport") and
                         left.get("model") and left["model"] == right.get("model") and
                         not left["scripted"] and not right["scripted"] for left, right in pairs)
            before = without["inputTokens"]
            after = with_memory["inputTokens"]
            ablation[phase] = {**metrics_for_phase, "paired": paired,
                               "inputTokenReduction": 1 - after / before if paired and before and after is not None else None,
                               "medianTimeReduction": 1 - with_memory["medianMs"] / without["medianMs"] if paired and without["medianMs"] else None,
                               "completionGain": with_memory["completionRate"] - without["completionRate"] if paired else None}
    return {"variants": metrics, "miniWoB": miniwob, "pairedMeasurement": enough, "viewportsMatch": viewports_match, "memoryAblation": ablation,
            "savings": savings, "performanceGatePassed": eligible}


if __name__ == "__main__":
    parser = ArgumentParser(description=__doc__)
    parser.add_argument("results", type=Path)
    args = parser.parse_args()
    print(json.dumps(compare([json.loads(line) for line in args.results.read_text(encoding="utf-8").splitlines()]), indent=2))
