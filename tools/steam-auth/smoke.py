#!/usr/bin/env python3
"""Bounded, redacted client-ticket smoke test for the RunwayMP Steam helper.

Run only outside Neodash, with RUNWAYMP_STEAM_API_DLL set to Neodash's supplied
Steamv147 steam_api64.dll and the built SteamAuthHelper executable as argv[1].
This process owns and shuts down only its own Steam client API context.
"""

import base64
import ctypes
import json
import os
import subprocess
import sys
import threading
import time
from pathlib import Path


APP_ID = 1514950
CALLBACK_GET_AUTH_SESSION_TICKET_RESPONSE = 163
ERESULT_OK = 1
MAX_TICKET_BYTES = 8192
CALLBACK_TIMEOUT_SECONDS = 10.0
HELPER_TIMEOUT_SECONDS = 12.0
MAX_HELPER_OUTPUT_BYTES = 16 * 1024
MAX_WORKER_OUTPUT_BYTES = 32 * 1024
OUTER_TIMEOUT_SECONDS = 25.0
HELPER_ERRORS = {
    "Steam BeginAuthSession rejected ticket (code 4)",
    "Steam ticket validation timed out",
    "Steam game-server login timed out",
    "Steam game-server runtime app ID mismatch",
    "Steam game-server initialization failed",
    "Steam game-server interface mismatch",
    "Steam game-server runtime unavailable",
    "Steam ticket validation rejected (code 4)",
}
SAFE_STAGES = {
    "invalid invocation", "missing helper or Steam runtime", "Steam client runtime unavailable",
    "Steam client exports unavailable", "Steam client initialization failed",
    "Steam client app context unavailable", "Steam client identity unavailable",
    "Steam client ticket refused", "worker internal failure", "worker timeout",
    "worker did not produce a valid smoke report", "redaction self-test passed",
}


def report(**values: object) -> None:
    # This is the only output path. Never add a ticket, Steam ID, JSON request,
    # helper stdout, or exception text here.
    print(json.dumps(values, separators=(",", ":")), flush=True)


def fail(stage: str) -> int:
    report(expected_app_id=APP_ID, stage=stage)
    return 1


def export(dll: ctypes.WinDLL, name: str, restype: object, argtypes: list[object]):
    try:
        function = getattr(dll, name)
    except AttributeError:
        return None
    function.restype = restype
    function.argtypes = argtypes
    return function


def helper_result(helper: Path, request: bytes, environment: dict[str, str], expected_id: str) -> tuple[bool, str]:
    try:
        completed = subprocess.run(
            [str(helper), "--runwaymp-steam-auth-json"],
            input=request,
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
            timeout=HELPER_TIMEOUT_SECONDS,
            env=environment,
            check=False,
        )
    except (OSError, subprocess.TimeoutExpired):
        return False, "helper unavailable"
    if len(completed.stdout) > MAX_HELPER_OUTPUT_BYTES:
        return False, "unexpected helper response"
    try:
        parsed = json.loads(completed.stdout.decode("utf-8"))
    except (UnicodeDecodeError, json.JSONDecodeError):
        return False, "unexpected helper response"
    if not isinstance(parsed, dict) or not isinstance(parsed.get("valid"), bool):
        return False, "unexpected helper response"
    if parsed["valid"] and completed.returncode == 0 and parsed.get("steam_id") == expected_id:
        return True, "ok"
    error = parsed.get("error")
    return False, error if isinstance(error, str) and error in HELPER_ERRORS else "unexpected helper response"


def safe_worker_report(value: object) -> dict[str, object] | None:
    if not isinstance(value, dict) or value.get("expected_app_id") != APP_ID:
        return None
    if set(value) == {"expected_app_id", "stage"} and value.get("stage") in SAFE_STAGES:
        return value
    required = {"expected_app_id", "ticket_bytes", "callback_result", "helper_valid", "helper_result"}
    if set(value) != required or isinstance(value.get("ticket_bytes"), bool) or not isinstance(value.get("ticket_bytes"), int):
        return None
    if not 0 < value["ticket_bytes"] <= MAX_TICKET_BYTES or isinstance(value.get("callback_result"), bool):
        return None
    callback = value["callback_result"]
    if callback != "timeout" and not isinstance(callback, int):
        return None
    if not isinstance(value.get("helper_valid"), bool):
        return None
    safe_results = HELPER_ERRORS | {"ok", "not run", "helper unavailable", "unexpected helper response"}
    return value if value.get("helper_result") in safe_results else None


def drain(stream, destination: bytearray) -> None:
    while True:
        chunk = stream.read(4096)
        if not chunk:
            return
        remaining = MAX_WORKER_OUTPUT_BYTES - len(destination)
        if remaining > 0:
            destination.extend(chunk[:remaining])


def supervise_worker(arguments: list[str]) -> tuple[int, dict[str, object] | None, bytes, bytes]:
    command = [sys.executable, str(Path(__file__).resolve()), *arguments]
    try:
        child = subprocess.Popen(command, stdout=subprocess.PIPE, stderr=subprocess.PIPE, stdin=subprocess.DEVNULL)
    except OSError:
        return 1, None, b"", b""
    captured_stdout, captured_stderr = bytearray(), bytearray()
    stdout_thread = threading.Thread(target=drain, args=(child.stdout, captured_stdout), daemon=True)
    stderr_thread = threading.Thread(target=drain, args=(child.stderr, captured_stderr), daemon=True)
    stdout_thread.start()
    stderr_thread.start()
    try:
        code = child.wait(timeout=OUTER_TIMEOUT_SECONDS)
    except subprocess.TimeoutExpired:
        child.kill()
        code = 1
    stdout_thread.join(timeout=1.0)
    stderr_thread.join(timeout=1.0)
    reports: list[dict[str, object]] = []
    for line in bytes(captured_stdout).splitlines():
        try:
            parsed = json.loads(line.decode("utf-8"))
        except (UnicodeDecodeError, json.JSONDecodeError):
            continue
        safe = safe_worker_report(parsed)
        if safe is not None:
            reports.append(safe)
    return code, reports[-1] if len(reports) == 1 else None, bytes(captured_stdout), bytes(captured_stderr)


def worker_main(helper_arg: str) -> int:
    if os.name != "nt":
        return fail("invalid invocation")
    helper = Path(helper_arg)
    runtime = os.environ.get("RUNWAYMP_STEAM_API_DLL", "")
    if not helper.is_file() or not runtime or not Path(runtime).is_file():
        return fail("missing helper or Steam runtime")

    # The app ID must be set before loading this process's Steam client API.
    environment = os.environ.copy()
    environment["SteamAppId"] = str(APP_ID)
    environment["SteamGameId"] = str(APP_ID)
    os.environ.update({"SteamAppId": str(APP_ID), "SteamGameId": str(APP_ID)})
    try:
        steam = ctypes.WinDLL(runtime)
    except OSError:
        return fail("Steam client runtime unavailable")

    init = export(steam, "SteamAPI_Init", ctypes.c_bool, [])
    shutdown = export(steam, "SteamAPI_Shutdown", None, [])
    run_callbacks = export(steam, "SteamAPI_RunCallbacks", None, [])
    get_user = export(steam, "SteamAPI_GetHSteamUser", ctypes.c_int, [])
    find_interface = export(steam, "SteamInternal_FindOrCreateUserInterface", ctypes.c_void_p, [ctypes.c_int, ctypes.c_char_p])
    logged_on = export(steam, "SteamAPI_ISteamUser_BLoggedOn", ctypes.c_bool, [ctypes.c_void_p])
    get_steam_id = export(steam, "SteamAPI_ISteamUser_GetSteamID", ctypes.c_uint64, [ctypes.c_void_p])
    get_ticket = export(steam, "SteamAPI_ISteamUser_GetAuthSessionTicket", ctypes.c_uint32, [ctypes.c_void_p, ctypes.c_void_p, ctypes.c_int, ctypes.POINTER(ctypes.c_uint32)])
    cancel_ticket = export(steam, "SteamAPI_ISteamUser_CancelAuthTicket", None, [ctypes.c_void_p, ctypes.c_uint32])
    get_app_id = export(steam, "SteamAPI_ISteamUtils_GetAppID", ctypes.c_uint32, [ctypes.c_void_p])
    register = export(steam, "SteamAPI_RegisterCallback", None, [ctypes.c_void_p, ctypes.c_int])
    unregister = export(steam, "SteamAPI_UnregisterCallback", None, [ctypes.c_void_p])
    if not all((init, shutdown, run_callbacks, get_user, find_interface, logged_on, get_steam_id, get_ticket, cancel_ticket, get_app_id, register, unregister)):
        return fail("Steam client exports unavailable")

    # CCallbackBase's three virtual methods are represented explicitly. The
    # callback functions and vtable remain referenced until unregistration.
    run_type = ctypes.WINFUNCTYPE(None, ctypes.c_void_p, ctypes.c_void_p)
    run2_type = ctypes.WINFUNCTYPE(None, ctypes.c_void_p, ctypes.c_void_p, ctypes.c_bool, ctypes.c_uint64)
    size_type = ctypes.WINFUNCTYPE(ctypes.c_int, ctypes.c_void_p)

    class CallbackVTable(ctypes.Structure):
        _fields_ = [("run", run_type), ("run2", run2_type), ("size", size_type)]

    class Callback(ctypes.Structure):
        _fields_ = [("vtable", ctypes.POINTER(CallbackVTable)), ("flags", ctypes.c_int), ("callback", ctypes.c_int)]

    class TicketResponse(ctypes.Structure):
        _fields_ = [("handle", ctypes.c_uint32), ("result", ctypes.c_int)]

    callback_result: list[int] = []

    @run_type
    def on_run(_this: int, data: int) -> None:
        if data:
            response = ctypes.cast(data, ctypes.POINTER(TicketResponse)).contents
            if response.handle == ticket_handle:
                callback_result.append(int(response.result))

    @run2_type
    def on_run2(this: int, data: int, _io_failure: bool, _call: int) -> None:
        on_run(this, data)

    @size_type
    def callback_size(_this: int) -> int:
        return ctypes.sizeof(TicketResponse)

    vtable = CallbackVTable(on_run, on_run2, callback_size)
    callback = Callback(ctypes.pointer(vtable), 0, CALLBACK_GET_AUTH_SESSION_TICKET_RESPONSE)
    initialized = False
    registered = False
    ticket_handle = 0
    ticket_bytes = 0
    try:
        if not init():
            return fail("Steam client initialization failed")
        initialized = True
        user = get_user()
        steam_user = find_interface(user, b"SteamUser020") if user else None
        utils = find_interface(user, b"SteamUtils009") if user else None
        if not steam_user or not utils or not logged_on(steam_user) or get_app_id(utils) != APP_ID:
            return fail("Steam client app context unavailable")
        raw_steam_id = get_steam_id(steam_user)
        if raw_steam_id == 0:
            return fail("Steam client identity unavailable")
        ticket = (ctypes.c_ubyte * MAX_TICKET_BYTES)()
        written = ctypes.c_uint32()
        register(ctypes.byref(callback), CALLBACK_GET_AUTH_SESSION_TICKET_RESPONSE)
        registered = True
        ticket_handle = int(get_ticket(steam_user, ticket, MAX_TICKET_BYTES, ctypes.byref(written)))
        ticket_bytes = int(written.value)
        if ticket_handle == 0 or not 0 < ticket_bytes <= MAX_TICKET_BYTES:
            return fail("Steam client ticket refused")
        deadline = time.monotonic() + CALLBACK_TIMEOUT_SECONDS
        while not callback_result and time.monotonic() < deadline:
            run_callbacks()
            time.sleep(0.02)
        if not callback_result:
            report(expected_app_id=APP_ID, ticket_bytes=ticket_bytes, callback_result="timeout", helper_valid=False, helper_result="not run")
            return 1
        callback_code = callback_result[-1]
        if callback_code != ERESULT_OK:
            report(expected_app_id=APP_ID, ticket_bytes=ticket_bytes, callback_result=callback_code, helper_valid=False, helper_result="not run")
            return 1
        # Keep the raw ticket solely in this request buffer while the helper
        # validates it. Neither the ticket nor the Steam ID reaches stdout.
        request = json.dumps({
            "ticket": base64.b64encode(bytes(ticket[:ticket_bytes])).decode("ascii"),
            "claimed_steam_id": str(raw_steam_id),
        }, separators=(",", ":")).encode("utf-8") + b"\n"
        valid, outcome = helper_result(helper, request, environment, str(raw_steam_id))
        report(expected_app_id=APP_ID, ticket_bytes=ticket_bytes, callback_result=callback_code, helper_valid=valid, helper_result=outcome)
        return 0 if callback_code == ERESULT_OK and valid else 1
    finally:
        if ticket_handle and 'steam_user' in locals():
            cancel_ticket(steam_user, ticket_handle)
        if registered:
            unregister(ctypes.byref(callback))
        if initialized:
            shutdown()


def noise_worker() -> int:
    # Exercises the outer capture path without loading Steam. These strings
    # must stay trapped in the parent buffers and must never reach its stdout.
    os.write(1, b"native privateSteamID=76561198000000001\n")
    os.write(2, b"native ticket-proof=not-for-output\n")
    report(expected_app_id=APP_ID, ticket_bytes=4, callback_result=ERESULT_OK, helper_valid=True, helper_result="ok")
    return 0


def outer_main(helper_arg: str) -> int:
    code, result, _stdout, _stderr = supervise_worker(["--worker", helper_arg])
    if result is None:
        return fail("worker did not produce a valid smoke report")
    report(**result)
    return 0 if code == 0 else 1


def redaction_self_test() -> int:
    code, result, captured_stdout, captured_stderr = supervise_worker(["--noise-worker"])
    expected = {
        "expected_app_id": APP_ID,
        "ticket_bytes": 4,
        "callback_result": ERESULT_OK,
        "helper_valid": True,
        "helper_result": "ok",
    }
    if code != 0 or result != expected or b"privateSteamID" not in captured_stdout or b"ticket-proof" not in captured_stderr:
        return fail("worker did not produce a valid smoke report")
    report(expected_app_id=APP_ID, stage="redaction self-test passed")
    return 0


def entrypoint() -> int:
    if len(sys.argv) == 3 and sys.argv[1] == "--worker":
        try:
            return worker_main(sys.argv[2])
        except BaseException:
            return fail("worker internal failure")
    if len(sys.argv) == 2 and sys.argv[1] == "--noise-worker":
        return noise_worker()
    if len(sys.argv) == 2 and sys.argv[1] == "--self-test":
        return redaction_self_test()
    if len(sys.argv) == 2:
        return outer_main(sys.argv[1])
    return fail("invalid invocation")


if __name__ == "__main__":
    raise SystemExit(entrypoint())
