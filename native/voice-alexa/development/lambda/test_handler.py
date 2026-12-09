"""Run beside the development handler and its platform-specific renderer."""
import os
import unittest
from unittest.mock import patch

from lambda_function import lambda_handler

SKILL = "amzn1.ask.skill.example"
APP = {"applicationId": SKILL}


def event(kind="LaunchRequest", intent=None):
    request = {"type": kind, "locale": "en-US"}
    if intent:
        request["intent"] = {"name": intent}
    return {"version": "1.0", "context": {"System": {"application": APP}},
            "session": {"application": APP}, "request": request}


@patch.dict(os.environ, RDC_ALEXA_SKILL_ID=SKILL)
class DevelopmentTests(unittest.TestCase):
    def test_open_and_help(self):
        for req in (event(), event("IntentRequest", "AMAZON.HelpIntent")):
            answer = lambda_handler(req, None)["response"]
            self.assertFalse(answer["shouldEndSession"])
            self.assertIn("saved app status", answer["outputSpeech"]["text"])
            self.assertIn("reprompt", answer)

    def test_close(self):
        for name in ("AMAZON.StopIntent", "AMAZON.CancelIntent"):
            self.assertEqual(lambda_handler(event("IntentRequest", name), None)["response"],
                             {"shouldEndSession": True})
        self.assertIsNone(lambda_handler(event("SessionEndedRequest"), None))

    def test_no_private_result(self):
        match = {"authority": f"amzn1.er-authority.echo-sdk.{SKILL}.RDC_DEVICE",
                 "status": {"code": "ER_SUCCESS_MATCH"},
                 "values": [{"value": {"id": "ipad", "name": "iPad"}}]}
        slot = {"name": "device", "value": "iPad",
                "resolutions": {"resolutionsPerAuthority": [match]}}
        for name in ("SavedAppStatusIntent", "SavedReachabilityIntent"):
            req = event("IntentRequest", name)
            req["request"]["intent"]["slots"] = {"device": slot}
            answer = lambda_handler(req, None)["response"]
            self.assertEqual(answer["outputSpeech"]["text"], "The status could not be verified.")

    def test_reject_invalid(self):
        for change in ({"version": "2"}, {"request": []}, {"context": {}},
                       {"session": {"application": {"applicationId": "other"}}},
                       {"request": {"type": "LaunchRequest", "extra": "x" * 262144}}):
            with self.subTest(field=next(iter(change))), self.assertRaises((ValueError, RuntimeError)):
                lambda_handler({**event(), **change}, None)
        with patch.dict(os.environ, RDC_ALEXA_SKILL_ID=""), self.assertRaises((ValueError, RuntimeError)):
            lambda_handler(event(), None)


if __name__ == "__main__":
    unittest.main()
