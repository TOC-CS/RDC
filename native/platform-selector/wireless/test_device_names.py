"""Synthetic discovery results only. No hardware or installer actions."""
import json
from pathlib import Path
import subprocess
import sys
import unittest
from unittest.mock import patch

import installer


def row(name, ident="a", **changes):
    return dict({"name": name, "id": ident * 24, "platform": "provider",
                 "family": "vendor_specific", "paired": True, "via": "network"}, **changes)


class NameTests(unittest.TestCase):
    def resolve(self, query, *rows):
        return installer.match_devices(query, list(rows))

    def test_generic_tv_includes_offline_and_wired_matches(self):
        rows = [row("Den", family="android_tv", via="usb"),
                row("Bedroom", "b", family="tizen_tv", paired=False, via="unavailable")]
        for order in (rows, rows[::-1]):
            result = self.resolve("install RDC on my TV", *order)
            self.assertEqual(result["status"], "ambiguous")
            self.assertEqual({x["name"] for x in result["candidates"]}, {"Den", "Bedroom"})

    def test_fire_stick_is_distinct_from_tablet_and_other_fire_tv(self):
        rows = [row("Fire HD", family="fire_os"), row("Fire TV Cube", "b"),
                row("Living Room Fire TV Stick 4K", "c")]
        for query in ("Firestick", "Fire Stick", "install latest RDC on my Fire TV Stick"):
            result = self.resolve(query, *rows)
            self.assertEqual(result["status"], "candidate")
            self.assertEqual(result["candidates"][0]["id"], "c"*24)

    def test_routes_collapse_without_exposing_private_fields(self):
        result = self.resolve("TV", row("TV", private="hidden"), row("TV", via="bluetooth"))
        self.assertEqual(result["status"], "candidate")
        self.assertNotIn("hidden", json.dumps(result))
        self.assertNotIn("via", result["candidates"][0])

    def test_any_device_by_full_name(self):
        self.assertEqual(self.resolve("CAFÉ Projector", row("Cafe\u0301_Projector"))["status"], "candidate")
        self.assertEqual(self.resolve("Kitchen TV", row("Den TV"))["status"], "no_match")

    def test_unrelated_models_and_short_substrings(self):
        self.assertEqual(self.resolve("TV", row("ATV trailer"))["status"], "no_match")
        self.assertEqual(self.resolve("Firestick", row("Kindle", family="fire_os"))["status"], "no_match")

    def test_duplicate_label_and_conflicting_id(self):
        self.assertEqual(self.resolve("Desk", row("Desk"), row("Desk", "b"))["status"], "ambiguous")
        with self.assertRaises(ValueError):
            self.resolve("Desk", row("Desk"), row("Desk", platform="android"))

    def test_invalid_input(self):
        for query, rows in [("", []), ("TV", [row("TV", id="bad")]), ("TV", [None])]:
            with self.assertRaises(ValueError):
                installer.match_devices(query, rows)

    def test_cli_consumes_snapshot_and_ignores_advertisements(self):
        data = {"onboarding": [{"name": "Firestick", "id": "e"*24}], "devices": []}
        p = subprocess.run([sys.executable, str(Path(installer.__file__)), "resolve", "Firestick"],
                           input=json.dumps(data), capture_output=True, text=True, timeout=5)
        self.assertEqual(p.returncode, 0, p.stderr)
        result = json.loads(p.stdout)
        self.assertEqual(result["status"], "no_match")
        self.assertEqual(result["candidates"], [])

    def test_resolve_never_calls_device_or_route_operations(self):
        import argparse
        import io
        data = json.dumps({"devices": [row("Studio", via="usb")]})
        with patch.object(sys, "stdin", io.TextIOWrapper(io.BytesIO(data.encode()))), \
             patch.object(installer, "targets", side_effect=AssertionError), \
             patch.object(installer, "select", side_effect=AssertionError), \
             patch.object(installer, "dispatch", side_effect=AssertionError):
            result = installer.execute(argparse.Namespace(action="resolve", query="Studio"))
        self.assertEqual(result["status"], "candidate")
        self.assertNotIn("usb", json.dumps(result))

    def test_phone_keeps_both_platforms_when_named(self):
        result = self.resolve("install the latest RDC on my phone",
                              row("iPhone 11", platform="apple"),
                              row("Office phone", "b", platform="android"))
        self.assertEqual(result["status"], "ambiguous")

    def test_explicit_room_with_possessive_is_preserved(self):
        rows = [row("My Office"), row("Other Office", "b")]
        self.assertEqual(self.resolve("Install RDC on My Office", *rows)["status"], "candidate")

    def test_oversized_and_incomplete_snapshots_are_rejected(self):
        for raw in (b'{"onboarding":[]}', b'{"devices":[]}' + b' ' * (1024 * 1024)):
            p = subprocess.run([sys.executable, str(Path(installer.__file__)), "resolve", "TV"],
                               input=raw, capture_output=True, timeout=5)
            self.assertNotEqual(p.returncode, 0)
            self.assertNotIn("candidates", json.loads(p.stdout))

    def test_other_device_family_and_qualified_fire_stick_label(self):
        self.assertEqual(self.resolve("digital signage", row("Lobby", family="digital_signage"))["status"], "candidate")
        rows = [row("Den Fire TV Stick 4K"), row("Bedroom Fire TV Stick 4K", "b")]
        result = self.resolve("Den Firestick 4K", *rows)
        self.assertEqual(result["status"], "candidate")
        self.assertEqual(result["candidates"][0]["name"], "Den Fire TV Stick 4K")
