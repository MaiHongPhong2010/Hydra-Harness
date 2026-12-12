from __future__ import annotations

import json
import sys
from pathlib import Path

import pytest

from hydra_harness import HarnessClient, HydraHarness, InitializeResponse, SdkProtocolError
from hydra_harness.errors import JsonRpcError


def event(kind: str, data: dict, session: str = "main") -> dict:
    return {"jsonrpc": "2.0", "method": "session.event", "params": {
        "sessionId": session, "event": {"type": kind, "data": data},
    }}


def completed(command: str = "owned", session: str = "main", **values) -> dict:
    return {"jsonrpc": "2.0", "method": "session.query.completed", "params": {
        "sessionId": session, "commandId": command,
        "finalResponse": "Command completed.", "finishReason": "completed", **values,
    }}


def command_reply(result: dict | None = None) -> dict:
    return {"jsonrpc": "2.0", "id": "$request", "result": {
        "kind": "command", "execution": {"commandId": "owned", "result": result or {"kind": "success", "text": "Command completed."}},
    }}


def prompt_frames(query: bool) -> list[dict]:
    return [
        event("agent/inbox/spliced", {"inserted": [{"id": "message"}]}),
        {"jsonrpc": "2.0", "id": "$request", "result": {
            **({"kind": "prompt"} if query else {}), "messageId": "message",
        }},
        event("assistant/message", {"message": {"content": [{"type": "text", "text": "Prompt retained."}]}}),
        event("turn/end", {"reason": {"kind": "max-tokens"}}),
        {"jsonrpc": "2.0", "method": "session.status", "params": {"sessionId": "main", "status": "idle"}},
    ]


def fake(tmp_path: Path, frames: list[dict], capabilities: object = True) -> tuple[HydraHarness, Path]:
    script = tmp_path / "query_runtime.py"
    dump = tmp_path / "requests.jsonl"
    script.write_text("""
import json, os, sys
for line in sys.stdin:
    message = json.loads(line)
    with open(os.environ['REQUEST_DUMP'], 'a') as out:
        out.write(json.dumps(message) + '\\n')
    method = message.get('method')
    if method == 'initialize':
        result = {'serverInfo': {'name': 'query-fixture'}}
        capability = json.loads(os.environ['QUERY_CAPABILITY'])
        if capability is not None:
            result['capabilities'] = {'sessionQuery': capability}
        print(json.dumps({'jsonrpc': '2.0', 'id': message['id'], 'result': result}), flush=True)
    elif method in ('session/prompt', 'session/query'):
        for frame in json.loads(os.environ['QUERY_FRAMES']):
            if frame.get('id') == '$request':
                frame['id'] = message['id']
            print(json.dumps(frame), flush=True)
    elif method == 'shutdown':
        print(json.dumps({'jsonrpc': '2.0', 'id': message['id'], 'result': {}}), flush=True)
        break
""".strip(), encoding="utf-8")
    harness = HydraHarness(
        cwd=str(tmp_path), launch_args_override=(sys.executable, str(script)),
        request_timeout_seconds=10,
        env={"REQUEST_DUMP": str(dump), "QUERY_CAPABILITY": json.dumps(capabilities), "QUERY_FRAMES": json.dumps(frames)},
    )
    return harness, dump


def requests(path: Path) -> list[dict]:
    return [json.loads(line) for line in path.read_text().splitlines()]


@pytest.mark.parametrize("capability", [None, False, 0, 1, "true", True])
def test_query_requires_explicit_server_true_and_preserves_prompt_results(tmp_path: Path, capability) -> None:
    enabled = capability is True
    harness, dump = fake(tmp_path, prompt_frames(enabled), capability)
    with harness:
        result = harness.run("/unrecognized still a prompt", session_id="main", time_zone="Asia/Tokyo")
    wire = requests(dump)
    assert wire[0]["params"]["capabilities"] == {"sessionQuery": True}
    assert wire[1]["method"] == ("session/query" if enabled else "session/prompt")
    assert wire[1]["params"]["timeZone"] == "Asia/Tokyo"
    assert result.final_response == "Prompt retained."
    assert result.finish_reason == "max-tokens"


@pytest.mark.parametrize("capabilities", [None, {"sessionQuery": True}, {"sessionQuery": False}])
def test_low_level_initialize_omits_capabilities_unless_requested(monkeypatch, capabilities) -> None:
    client = HarnessClient()
    seen = []

    def request(method, payload, **_kwargs):
        seen.append((method, payload))
        return InitializeResponse()

    monkeypatch.setattr(client, "request", request)
    client.initialize(cwd=".", capabilities=capabilities)
    assert ("capabilities" in seen[0][1]) == (capabilities is not None)
    if capabilities is not None:
        assert seen[0][1]["capabilities"] == capabilities


@pytest.mark.parametrize("completion_before_ack", [True, False])
def test_instant_query_subscribes_before_request_and_uses_exact_command_lifecycle(tmp_path: Path, completion_before_ack: bool) -> None:
    frames = [
        event("command/run", {"commandId": "stale", "name": "permission"}),
        completed("stale", finalResponse=7),
        event("command/run", {"commandId": "owned", "name": "permission"}),
        event("command/done", {"commandId": "owned", "kind": "success", "text": "Command completed."}),
    ]
    frames += [completed(), command_reply()] if completion_before_ack else [command_reply(), completed()]
    harness, dump = fake(tmp_path, frames)
    seen = []
    with harness:
        result = harness.run("/permission read-only", session_id="main", on_notification=seen.append)
    assert result.final_response == "Command completed."
    assert result.finish_reason == "completed"
    assert [row["data"]["commandId"] for row in result.events] == ["owned", "owned"]
    assert seen == result.notifications
    assert [row["method"] for row in requests(dump)] == ["initialize", "session/query", "shutdown"]


def test_query_preserves_descendants_observers_and_ignores_other_command_completion(tmp_path: Path) -> None:
    frames = [
        event("command/run", {"commandId": "owned", "name": "plan"}), command_reply(),
        {"jsonrpc": "2.0", "method": "subagent.started", "params": {"parentSessionId": "main", "childSessionId": "child"}},
        event("assistant/message", {"message": {"content": [{"type": "text", "text": "Child reply."}]}}, "child"),
        completed("other", finalResponse=7, finishReason=8),
        completed("owned", "child", finalResponse="Child completion."),
        {"jsonrpc": "2.0", "method": "session.status", "params": {"sessionId": "main", "status": "idle"}},
        event("command/done", {"commandId": "owned", "kind": "success", "text": "Command completed."}),
        event("assistant/message", {"message": {"content": [{"type": "text", "text": "Final model wrapup."}]}}),
        event("turn/end", {"reason": {"kind": "max-tokens"}}),
        completed(finalResponse="Final model wrapup.", finishReason="max-tokens"),
    ]
    harness, _ = fake(tmp_path, frames)
    seen = []
    with harness:
        result = harness.run("/plan Prepare the task", session_id="main", on_notification=seen.append)
    assert result.final_response == "Final model wrapup."
    assert result.finish_reason == "max-tokens"
    assert seen == result.notifications
    assert any(row.payload.get("sessionId") == "child" for row in seen)
    assert not any("Child reply." in json.dumps(row) for row in result.events)
    assert result.events[0]["type"] == "command/run"


def test_command_refusal_is_a_correlated_result_without_a_model_turn(tmp_path: Path) -> None:
    result = {"kind": "error", "text": "Unknown preset."}
    frames = [event("command/run", {"commandId": "owned", "name": "permission"}),
        event("command/done", {"commandId": "owned", **result}),
        completed(finalResponse="Unknown preset.", finishReason="error"), command_reply(result)]
    harness, dump = fake(tmp_path, frames)
    with harness:
        run = harness.run("/permission invalid", session_id="main")
    assert run.final_response == "Unknown preset."
    assert run.finish_reason == "error"
    assert [row["type"] for row in run.events] == ["command/run", "command/done"]
    assert [row["method"] for row in requests(dump)] == ["initialize", "session/query", "shutdown"]


def test_query_does_not_replace_notification_observer_exceptions(tmp_path: Path) -> None:
    frames = [event("command/run", {"commandId": "owned", "name": "plan"}), command_reply()]
    harness, _ = fake(tmp_path, frames)

    def observe(_notification):
        raise TypeError("observer failure")

    with harness, pytest.raises(TypeError, match="observer failure"):
        harness.run("/plan Work", session_id="main", on_notification=observe)


@pytest.mark.parametrize("bad", [
    event("command/run", {"commandId": "owned", "name": 7}),
    event("command/done", {"commandId": "owned", "kind": "success", "text": "Command completed."}),
    completed(),
])
def test_query_rejects_matching_lifecycle_without_a_valid_start(tmp_path: Path, bad: dict) -> None:
    harness, _ = fake(tmp_path, [bad, command_reply()])
    with harness, pytest.raises(SdkProtocolError):
        harness.run("/permission read-only", session_id="main")


@pytest.mark.parametrize("tail", [
    [event("command/run", {"commandId": "owned", "name": "plan"})],
    [event("command/done", {"commandId": "owned", "kind": 7})],
    [event("command/done", {"commandId": "owned", "kind": "error", "text": "Different result."})],
    [completed()],
    [event("command/done", {"commandId": "owned", "kind": "success", "text": "Command completed."}), completed(finalResponse=7)],
    [event("command/done", {"commandId": "owned", "kind": "success", "text": "Command completed."}), completed(finishReason=7)],
    [event("command/done", {"commandId": "owned", "kind": "success", "text": "Command completed."}), event("command/done", {"commandId": "owned", "kind": "success", "text": "Command completed."})],
])
def test_query_rejects_malformed_matching_results_and_completion(tmp_path: Path, tail: list[dict]) -> None:
    harness, _ = fake(tmp_path, [event("command/run", {"commandId": "owned", "name": "plan"}), *tail, command_reply()])
    with harness, pytest.raises(SdkProtocolError):
        harness.run("/plan Work", session_id="main")


@pytest.mark.parametrize("response", [
    {"kind": "unknown"}, {"kind": "prompt"},
    {"kind": "command", "execution": {"commandId": 7, "result": {"kind": "success"}}},
])
def test_malformed_query_acknowledgements_never_append_prompt_fallback(tmp_path: Path, response: dict) -> None:
    harness, dump = fake(tmp_path, [{"jsonrpc": "2.0", "id": "$request", "result": response}])
    with harness, pytest.raises(SdkProtocolError):
        harness.run("/plan Work", session_id="main")
    assert [row["method"] for row in requests(dump)] == ["initialize", "session/query", "shutdown"]


def test_query_rpc_refusal_never_resends_as_a_prompt(tmp_path: Path) -> None:
    harness, dump = fake(tmp_path, [{"jsonrpc": "2.0", "id": "$request", "error": {"code": -32603, "message": "Invalid command combination."}}])
    with harness, pytest.raises(JsonRpcError, match="Invalid command combination"):
        harness.run("/plan Work", session_id="main")
    assert [row["method"] for row in requests(dump)] == ["initialize", "session/query", "shutdown"]
