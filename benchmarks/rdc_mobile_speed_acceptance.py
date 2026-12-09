#!/usr/bin/env python3
"""Fail-closed, per-sample physical mobile responsiveness acceptance."""
from __future__ import annotations
import argparse
import json
import math
import re
from pathlib import Path

MAX_MS = 300.0
MIN_SAMPLES = 30
ROUTES = frozenset(("local_physical", "chatgpt_physical"))
REQUIRED_METRICS = (
    "driver_ready", "session_ready", "app_launch", "control_discovery",
    "verified_frame", "input_acknowledgement", "action_to_frame",
    "simultaneous_input_acknowledgement", "simultaneous_action_to_frame",
    "verified_feedback_interval",
    "intent_to_first_verified_feedback", "feedback_to_next_dispatch",
    "closed_loop_cycle",
)
CAMPAIGN_FIELDS = frozenset((
    "schema", "scope", "route", "source_revision", "artifact_sha256",
    "cleanup_verified", "samples",
))
SAMPLE_FIELDS = frozenset(("id", "elapsed_ms", "success", "verified"))

def _hex(value, length):
    return isinstance(value, str) and re.fullmatch("[0-9a-f]{%d}" % length, value) is not None

def _duration(value):
    if type(value) not in (int, float):
        return False
    try:
        return math.isfinite(value) and value >= 0
    except (OverflowError, TypeError):
        return False

def evaluate(campaign, *, expected_route):
    reasons = []
    if type(campaign) is not dict:
        campaign = {}
        reasons.append("malformed_campaign")
    if set(campaign) != CAMPAIGN_FIELDS:
        reasons.append("campaign_fields")
    if type(campaign.get("schema")) is not int or campaign.get("schema") != 1:
        reasons.append("unsupported_schema")
    if campaign.get("scope") != "physical_device":
        reasons.append("physical_evidence_required")
    if expected_route not in ROUTES or campaign.get("route") != expected_route:
        reasons.append("route_mismatch")
    if not _hex(campaign.get("source_revision"), 40):
        reasons.append("unverified_source_identity")
    if not _hex(campaign.get("artifact_sha256"), 64):
        reasons.append("unverified_artifact_identity")
    if campaign.get("cleanup_verified") is not True:
        reasons.append("cleanup_unverified")
    samples = campaign.get("samples")
    if type(samples) is not dict:
        reasons.append("malformed_samples")
        samples = {}
    if set(samples) - set(REQUIRED_METRICS):
        reasons.append("unknown_metrics")
    metrics = {}
    for key in REQUIRED_METRICS:
        rows = samples.get(key, [])
        invalid = 0
        if type(rows) is not list:
            rows = []
            invalid = 1
        seen = set()
        durations = []
        failed = 0
        for row in rows:
            if type(row) is not dict or set(row) != SAMPLE_FIELDS:
                invalid += 1
                continue
            sid = row["id"]
            if not isinstance(sid, str) or not 1 <= len(sid) <= 256 or sid in seen:
                invalid += 1
            else:
                seen.add(sid)
            if row["success"] is not True or row["verified"] is not True:
                failed += 1
            value = row["elapsed_ms"]
            if _duration(value):
                durations.append(value)
            else:
                invalid += 1
        over = sum(value > MAX_MS for value in durations)
        passed = (len(rows) >= MIN_SAMPLES and invalid == 0 and failed == 0 and over == 0
                  and len(durations) == len(rows))
        metrics[key] = {
            "count": len(rows), "valid_durations": len(durations),
            "invalid": invalid, "unsuccessful_or_unverified": failed,
            "over_budget": over,
            "max_ms": max(durations) if durations else None,
            "qualified": passed,
        }
        if not passed:
            reasons.append(key + ":not_qualified")
    return {"qualified": not reasons, "maximum_ms": MAX_MS,
            "minimum_samples_per_metric": MIN_SAMPLES,
            "route": expected_route, "reasons": reasons, "metrics": metrics}

def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("receipt", type=Path)
    parser.add_argument("--route", required=True, choices=sorted(ROUTES))
    args = parser.parse_args()
    try:
        data = json.loads(args.receipt.read_text(encoding="utf-8"))
        result = evaluate(data, expected_route=args.route)
    except (OSError, UnicodeError, ValueError):
        result = {"qualified": False, "maximum_ms": MAX_MS,
                  "route": args.route, "reasons": ["receipt_unreadable"]}
    print(json.dumps(result, indent=2, allow_nan=False))
    return 0 if result["qualified"] else 1

if __name__ == "__main__":
    raise SystemExit(main())
