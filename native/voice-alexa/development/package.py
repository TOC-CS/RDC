"""Assemble an unpublished Alexa draft. The existing host supplies the endpoint."""
import json
from pathlib import Path
import sys
from zipfile import ZipFile, ZipInfo, ZIP_DEFLATED

here = Path(__file__).resolve().parent
parts = {
    "skill.json": here / "skill.json",
    "interactionModels/custom/en-US.json": here.parent / "model/en-US.json",
}
data = {name: path.read_bytes() for name, path in parts.items()}
manifest = json.loads(data["skill.json"])["manifest"]
model = json.loads(data["interactionModels/custom/en-US.json"])["interactionModel"]["languageModel"]
names = {i["name"] for i in model["intents"]}
required = {"SavedAppStatusIntent", "SavedReachabilityIntent", "AMAZON.HelpIntent",
            "AMAZON.CancelIntent", "AMAZON.StopIntent"}
if not required <= names or model["invocationName"] != "remote desktop commander":
    raise ValueError("Check the status model and invocation name")
if "en-US" not in manifest["publishingInformation"]["locales"]:
    raise ValueError("Missing en-US metadata")
out = Path(sys.argv[1])
with ZipFile(out, "x") as archive:
    for name, raw in data.items():
        archive.writestr(ZipInfo(name), raw, compress_type=ZIP_DEFLATED)
with ZipFile(out) as archive:
    if archive.namelist() != list(data) or any(archive.read(n) != v for n, v in data.items()):
        raise ValueError("Package readback did not match the reviewed inputs")
print("Draft manifest and en-US interaction model verified locally. No upload performed.")
