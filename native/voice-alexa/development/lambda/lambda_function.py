import json
import os
import subprocess

_MAX_PAYLOAD_BYTES = 262144
_MAX_OUTPUT_BYTES = 262144
_RENDERER_PATH = os.path.join(
    os.path.dirname(os.path.abspath(__file__)), "rdc-alexa-render"
)


def _invalid_request():
    raise ValueError("Invalid request") from None


def _invalid_output():
    raise RuntimeError("Invalid renderer output") from None


def _application_id(container):
    application = container.get("application")
    if not isinstance(application, dict):
        _invalid_request()
    application_id = application.get("applicationId")
    if not isinstance(application_id, str) or not application_id:
        _invalid_request()
    return application_id


def lambda_handler(event, context):
    expected_skill_id = os.environ.get("RDC_ALEXA_SKILL_ID")
    if not isinstance(expected_skill_id, str) or not expected_skill_id:
        _invalid_request()

    if not isinstance(event, dict) or event.get("version") != "1.0":
        _invalid_request()

    request = event.get("request")
    if not isinstance(request, dict):
        _invalid_request()

    request_context = event.get("context")
    if not isinstance(request_context, dict):
        _invalid_request()
    system = request_context.get("System")
    if not isinstance(system, dict):
        _invalid_request()
    if _application_id(system) != expected_skill_id:
        _invalid_request()

    if "session" in event:
        session = event["session"]
        if not isinstance(session, dict):
            _invalid_request()
        if _application_id(session) != expected_skill_id:
            _invalid_request()

    try:
        payload = json.dumps(
            {"version": "1.0", "request": request},
            ensure_ascii=False,
            allow_nan=False,
            separators=(",", ":"),
        ).encode("utf-8")
    except (TypeError, ValueError, RecursionError):
        _invalid_request()

    if len(payload) > _MAX_PAYLOAD_BYTES:
        _invalid_request()

    try:
        completed = subprocess.run(
            [_RENDERER_PATH],
            input=payload,
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
            env={"RDC_ALEXA_SKILL_ID": expected_skill_id},
            timeout=2,
            check=False,
            shell=False,
        )
    except (OSError, subprocess.SubprocessError):
        raise RuntimeError("Renderer execution failed") from None

    if completed.returncode != 0:
        raise RuntimeError("Renderer execution failed")
    if len(completed.stdout) > _MAX_OUTPUT_BYTES:
        _invalid_output()

    try:
        rendered = json.loads(completed.stdout.decode("utf-8"))
    except (UnicodeDecodeError, json.JSONDecodeError, RecursionError):
        _invalid_output()

    if rendered is not None and not isinstance(rendered, dict):
        _invalid_output()
    return rendered
